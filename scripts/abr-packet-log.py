#!/usr/bin/env python3
"""Join a host and a client packet log (format "PFPKTLOG", version 1) of one session and print,
per video and probe frame, the timing and capacity figures of SQP, NDTC and Pudica.

    abr-packet-log.py HOST_LOG CLIENT_LOG [--csv out.csv] [--truth-kbps N] [--frames N]
        [--wire-overhead BYTES] [--window-frames W]
        [--allow-loss] [--merge-full-reads] [--min-burst-us N]
    abr-packet-log.py --selftest

Host and client stamps come from unrelated monotonic clocks. A client stamp minus a host stamp
is only comparable with another such difference. Times print in microseconds, rates in kbit/s.
"""

import argparse
import collections
import csv
import math
import os
import statistics
import struct
import sys
from datetime import datetime, timezone

# ---------------------------------------------------------------- format

MAGIC = b"PFPKTLOG"
VERSION = 1
HEADER = struct.Struct("<8sHBBIQQI28x")
RECORD_SIZE = 32
PACKET = struct.Struct("<BBBBIQIHHHHHH")
FRAME_SENT = struct.Struct("<BBBBIQIIII")
FRAME_RECV = struct.Struct("<BBBBIQIHH8x")
NOTE = struct.Struct("<BBHIQ16x")
assert HEADER.size == 64
assert {PACKET.size, FRAME_SENT.size, FRAME_RECV.size, NOTE.size} == {RECORD_SIZE}

K_PACKET, K_SENT, K_RECV, K_NOTE = 0, 1, 2, 3
KIND_NAMES = {K_PACKET: "packet", K_SENT: "frame-sent", K_RECV: "frame-recv", K_NOTE: "note"}
HOST, CLIENT = 0, 1
F_PROBE, F_PARITY, F_REFUSED, F_IGNORED = 1, 2, 4, 8  # packet flags
S_KEYFRAME = 2  # frame-sent flags
R_COMPLETE, R_PARITY_USED, R_GIVEN_UP = 2, 4, 8  # frame-received flags

# Field order is the record's byte order.
Packet = collections.namedtuple(
    "Packet",
    "kind flags stream pad frame t dt block shard size batch data_shards recovery_shards",
)
Sent = collections.namedtuple("Sent", "kind flags stream fec frame t bytes pace bitrate pad")
Recv = collections.namedtuple("Recv", "kind flags stream pad frame t bytes data recovery")
Log = collections.namedtuple("Log", "side wall_ns mono_ns pid packets frames counts dropped")

# ---------------------------------------------------------------- reader


def parse_log(data, side, name):
    """Parse one log. `frames` maps (stream, probe, frame) to its frame record."""
    if len(data) < HEADER.size or data[:8] != MAGIC:
        sys.exit(f"abr-packet-log: {name}: not a packet log")
    _, version, got_side, _, size, wall, mono, pid = HEADER.unpack_from(data)
    if version != VERSION or size != RECORD_SIZE:
        sys.exit(f"abr-packet-log: {name}: unsupported version {version} or record size {size}")
    if got_side != side:
        sys.exit(f"abr-packet-log: {name}: not a {('host', 'client')[side]} log")
    packets, frames, counts, dropped = [], {}, collections.Counter(), 0
    # ponytail: the whole log sits in memory; stream it if a session outgrows RAM.
    for off in range(HEADER.size, len(data) - RECORD_SIZE + 1, RECORD_SIZE):
        kind = data[off]
        counts[KIND_NAMES.get(kind, "unknown")] += 1
        if kind == K_PACKET:
            packets.append(Packet._make(PACKET.unpack_from(data, off)))
        elif kind == (K_SENT if side == HOST else K_RECV):
            if side == HOST:
                rec = Sent._make(FRAME_SENT.unpack_from(data, off))
            else:
                rec = Recv._make(FRAME_RECV.unpack_from(data, off))
            frames.setdefault((rec.stream, rec.flags & F_PROBE, rec.frame), rec)
        elif kind == K_NOTE:
            _, what, _, count, _ = NOTE.unpack_from(data, off)
            if what == 0:
                dropped += count
    return Log(side, wall, mono, pid, packets, frames, counts, dropped)


# ---------------------------------------------------------------- writer (self-test)


def pack_header(side, wall_ns=1_760_000_000_000_000_000, mono_ns=0, pid=1):
    return HEADER.pack(MAGIC, VERSION, side, 0, RECORD_SIZE, wall_ns, mono_ns, pid)


def pack_packet(frame, t, shard, batch, flags=0, size=1200, dt=1000, stream=0, block=0):
    return PACKET.pack(
        K_PACKET, flags, stream, 0, frame, t, dt, block, shard, size, batch & 0xFFFF, 100, 0
    )


def pack_frame_sent(frame, t, frame_bytes, flags=0, stream=0):
    return FRAME_SENT.pack(K_SENT, flags, stream, 10, frame, t, frame_bytes, 480000, 57600, 0)


def pack_frame_recv(frame, t, frame_bytes, flags=R_COMPLETE, stream=0):
    return FRAME_RECV.pack(K_RECV, flags, stream, 0, frame, t, frame_bytes, 100, 0)


def pack_note(count, t=0):
    return NOTE.pack(K_NOTE, 0, 0, count, t)


INTERVAL_NS = 1_000_000_000 // 60
OFFSET_NS = 987_654_321_000_000


def synth(
    frames=60,
    packets=100,
    cap_bps=50e6,
    reads=1,
    drop=(),
    queue_from=None,
    drift_ppm=0,
    probes=0,
    overhead=0,
    vary=False,
    late_last_ns=0,
):
    """A 60 fps session: each frame leaves in 5 batches over 2 ms and crosses a 3 ms path.

    The path serialises packets within one frame only, so a frame longer than the frame
    interval leaves no queue behind for the next one.
    """
    host, client = [pack_header(HOST)], [pack_header(CLIENT)]
    host_batch = client_batch = 0
    # vary: frame sizes from half of `packets` to all of them.
    jobs = [(i, 0, packets * (4 + i % 5) // 8 if vary else packets, 1200) for i in range(frames)]
    jobs += [(i, F_PROBE, 20, 1200) for i in range(probes)]
    for frame, probe, count, size in jobs:
        start = 1_000_000_000 + frame * INTERVAL_NS + (8_000_000 if probe else 0)
        link_free, arrivals = 0, []
        per_batch = max(1, count // 5)
        for n in range(count):
            sent = start + (n // per_batch) * 500_000
            batch = host_batch + n // per_batch
            host.append(pack_packet(frame, sent, n, batch, probe, size, dt=20_000))
            link_free = max(link_free, sent + 3_000_000) + round((size + overhead) * 8e9 / cap_bps)
            late = 5_000_000 if queue_from is not None and frame >= queue_from else 0
            if not (not probe and frame in drop and n >= count - 10):
                arrivals.append((n, link_free + late))
        host_batch += (count - 1) // per_batch + 1
        host.append(pack_frame_sent(frame, start, count * size, probe))
        stamp = 0
        for i in range(0, len(arrivals), reads):
            group = arrivals[i : i + reads]
            true = group[-1][1]
            stamp = OFFSET_NS + true + round(true * drift_ppm / 1e6)
            if i + reads >= len(arrivals):
                stamp += late_last_ns
            for n, _ in group:
                client.append(pack_packet(frame, stamp, n, client_batch, probe, size, dt=5_000))
            client_batch += 1
        flags = probe | (R_COMPLETE if len(arrivals) == count else R_GIVEN_UP)
        client.append(pack_frame_recv(frame, stamp, len(arrivals) * size, flags))
    return b"".join(host), b"".join(client)


# ---------------------------------------------------------------- per frame

COLUMNS = (
    "stream probe frame s_first_us s_last_us send_us sent_pkts sent_bytes refused_pkts "
    "send_batches frame_bytes pace_kbps bitrate_kbps keyframe fec_percent gap_prev_us "
    "r_first_us r_last_us recv_us recv_pkts recv_bytes lost_pkts first_gap_pos recv_batches "
    "first_batch_pkts first_batch_bytes last_batch_pkts stretch "
    "pump_delay_p50_us pump_delay_max_us complete parity_used given_up transit_first_us "
    "transit_min_us wait_us link_time_us t_us share stretched c_disp_kbps c_disp_b_kbps "
    "c_sqp_kbps c_slope_kbps pace_obs_kbps pace_obs_b_kbps bur c_sum_kbps c_line_kbps line_a_us valid c_top_kbps c_max_kbps"
).split()

Join = collections.namedtuple("Join", "sent refused received lost orphans dups host_dups")


def percentile(values, p):
    """Nearest-rank percentile; None for no values."""
    s = sorted(values)
    return s[max(0, math.ceil(p * len(s) / 100) - 1)] if s else None


def ratio(num, den):
    return num / den if num is not None and den is not None and den > 0 else None


def kbps(wire_bytes, us):
    return ratio(wire_bytes * 8000, us)


def fit_slope(points):
    """Least-squares slope of (x, y) points; None when x does not vary."""
    if len(points) < 2:
        return None
    mx = sum(x for x, _ in points) / len(points)
    my = sum(y for _, y in points) / len(points)
    return ratio(
        sum((x - mx) * (y - my) for x, y in points), sum((x - mx) ** 2 for x, _ in points)
    )


def key_of(p):
    return (p.stream, p.flags & F_PROBE, p.frame)


def order_of(p):
    return (p.t, p.block, p.shard)


def join(host, client):
    """Match packets by identity. Returns {frame key: (sent, refused, received)} and totals."""
    frames = collections.defaultdict(lambda: ([], [], []))
    sent, refused, host_dups = {}, 0, 0
    for p in sorted(host.packets, key=order_of):
        if p.flags & F_REFUSED:
            refused += 1
            frames[key_of(p)][1].append(p)
            continue
        ident = key_of(p) + (p.block, p.shard)
        if ident in sent:
            host_dups += 1
            continue
        sent[ident] = p
        frames[key_of(p)][0].append(p)
    seen, orphans, dups = set(), 0, 0
    for p in sorted(client.packets, key=order_of):
        ident = key_of(p) + (p.block, p.shard)
        if ident in seen:
            dups += 1
            continue
        seen.add(ident)
        if ident in sent:
            frames[key_of(p)][2].append(p)
        else:
            orphans += 1
    received = sum(len(f[2]) for f in frames.values())
    totals = Join(len(sent), refused, received, len(sent) - received, orphans, dups, host_dups)
    return frames, totals


def read_sizes(packets):
    """Packets each client read returned, keyed (batch, stamp)."""
    return collections.Counter((p.batch, p.t) for p in packets)


def first_read(got, sizes):
    """The frame's first read. With `sizes`, also each read queued behind a full one:
    the read before returned the log's largest count and this one is within 200 us."""
    last = got[0]
    first = []
    full = max(sizes.values()) if sizes else 0
    for p in got:
        if (p.batch, p.t) != (last.batch, last.t):
            if not sizes or sizes[(last.batch, last.t)] < full or p.t - last.t > 200_000:
                break
        first.append(p)
        last = p
    return first


def frame_row(key, sent, refused, got, host_rec, client_rec, overhead, sizes=None):
    """The figures one frame has on its own; `sent` and `got` are in stamp order.

    Byte columns are UDP payload; a rate counts `overhead` more per packet."""
    row = dict.fromkeys(COLUMNS)
    s_first, s_last = sent[0].t, sent[-1].t
    sent_bytes = sum(p.size for p in sent)
    send_us = (s_last - s_first) / 1000
    row.update(
        stream=key[0],
        probe=key[1],
        frame=key[2],
        s_first_us=s_first / 1000,
        s_last_us=s_last / 1000,
        send_us=send_us,
        sent_pkts=len(sent),
        sent_bytes=sent_bytes,
        refused_pkts=len(refused),
        send_batches=len({p.batch for p in sent}),
        recv_pkts=len(got),
        recv_bytes=sum(p.size for p in got),
        lost_pkts=len(sent) - len(got),
        recv_batches=len({p.batch for p in got}),
        pace_obs_kbps=kbps(sent_bytes - sent[0].size + overhead * (len(sent) - 1), send_us),
        _s_first=s_first,
    )
    if row["send_batches"] >= 2:
        # A send call is stamped before it: the last call's bytes leave after SEND ends.
        before = sum(p.size + overhead for p in sent if p.batch != sent[-1].batch)
        row["pace_obs_b_kbps"] = kbps(before, send_us)
    if host_rec:
        row.update(
            frame_bytes=host_rec.bytes,
            pace_kbps=host_rec.pace or None,
            bitrate_kbps=host_rec.bitrate or None,
            keyframe=int(bool(host_rec.flags & S_KEYFRAME)),
            fec_percent=host_rec.fec,
        )
    if client_rec:
        row.update(
            complete=int(bool(client_rec.flags & R_COMPLETE)),
            parity_used=int(bool(client_rec.flags & R_PARITY_USED)),
            given_up=int(bool(client_rec.flags & R_GIVEN_UP)),
        )
    have = {(p.block, p.shard) for p in got}
    order = enumerate(sent)
    gap = next((i for i, p in order if (p.block, p.shard) not in have), None)
    row["first_gap_pos"] = None if gap is None else gap / len(sent)
    if got:
        delays = [p.dt / 1000 for p in got]
        first = [p.size for p in first_read(got, sizes)]
        row.update(
            first_batch_pkts=len(first),
            first_batch_bytes=sum(first),
            last_batch_pkts=sum(p.batch == got[-1].batch for p in got),
            stretch=ratio((got[-1].t - got[0].t) / 1000, send_us),
        )
        row.update(
            r_first_us=got[0].t / 1000,
            r_last_us=got[-1].t / 1000,
            recv_us=(got[-1].t - got[0].t) / 1000,
            pump_delay_p50_us=percentile(delays, 50),
            pump_delay_max_us=max(delays),
            transit_first_us=(got[0].t - s_first) / 1000,
            _r_last_minus_s_first=(got[-1].t - s_first) / 1000,
        )
    return row


def set_baseline(rows, window_us):
    """transit_min: the least transit_first whose s_first is at most one window back."""
    low = collections.deque()  # (s_first ns, transit), transit increasing
    ordered = sorted(rows, key=lambda r: r["_s_first"])
    added = 0
    for row in ordered:
        now = row["_s_first"]
        while added < len(ordered) and ordered[added]["_s_first"] <= now:
            t = ordered[added]["transit_first_us"]
            if t is not None:
                while low and low[-1][1] >= t:
                    low.pop()
                low.append((ordered[added]["_s_first"], t))
            added += 1
        while low and now - low[0][0] > window_us * 1000:
            low.popleft()
        row["transit_min_us"] = low[0][1] if low else None


def slope_capacity(got, overhead):
    """Slope of cumulative bytes at the end of each client read, over the read's stamp."""
    ends, total = {}, 0
    for p in got:
        total += p.size + overhead
        ends[p.batch] = (p.t, total)
    if len(ends) < 3:
        return None
    t0 = got[0].t
    slope = fit_slope([((t - t0) / 1000, b) for t, b in ends.values()])
    return None if slope is None or slope <= 0 else slope * 8000


def window_capacity(rows, width):
    """c_sum and c_line over the last `width` frames with a c_disp_b, per (stream, probe).

    B is the bytes after the first read, R is RECV; c_line fits R = a + b * B."""
    windows = collections.defaultdict(lambda: collections.deque(maxlen=width))
    for row in rows:
        after = row.pop("_after", None)
        if row["c_disp_b_kbps"] is None:
            continue
        window = windows[(row["stream"], row["probe"])]
        window.append((after, row["recv_us"]))
        if len(window) < 8:
            continue
        sizes = [b for b, _ in window]
        row["c_sum_kbps"] = kbps(sum(sizes), sum(r for _, r in window))
        slope = fit_slope(window)
        mean = sum(sizes) / len(sizes)
        if slope is not None and slope > 0 and max(sizes) - min(sizes) >= 0.2 * mean:
            row["c_line_kbps"] = 8000 / slope
            row["line_a_us"] = sum(r for _, r in window) / len(window) - slope * mean


def held_capacity(rows, width):
    """c_top (p90) and c_max of the c_disp_b of the last `width` valid frames, per
    (stream, probe). Written on every frame once 5 valid frames are in."""
    windows = collections.defaultdict(lambda: collections.deque(maxlen=width))
    for row in rows:
        window = windows[(row["stream"], row["probe"])]
        if row["valid"]:
            window.append(row["c_disp_b_kbps"])
        if len(window) >= 5:
            row["c_top_kbps"] = percentile(window, 90)
            row["c_max_kbps"] = max(window)


def analyze(host, client, opts):
    frames, totals = join(host, client)
    sizes = read_sizes(client.packets) if opts.merge_full_reads else None
    rows = []
    for key in sorted(frames):
        sent, refused, got = frames[key]
        if sent:
            row = frame_row(key, sent, refused, got, host.frames.get(key), client.frames.get(key), opts.wire_overhead, sizes)
            row["_got"] = got
            rows.append(row)

    # Pooled by default: the baseline is a property of the clock pair and the path.
    classes = collections.defaultdict(list)
    for row in rows:
        classes[(row["stream"], row["probe"]) if opts.baseline_per_class else None].append(row)
    for members in classes.values():
        set_baseline(members, opts.baseline_window * 1e6)

    previous, gaps = {}, collections.defaultdict(list)
    for row in rows:  # sorted by (stream, probe, frame)
        kind = (row["stream"], row["probe"])
        if kind in previous:
            row["gap_prev_us"] = (row["_s_first"] - previous[kind]) / 1000
            gaps[kind].append(row["gap_prev_us"])
        previous[kind] = row["_s_first"]
    interval = {}
    for stream in {r["stream"] for r in rows}:
        if opts.fps:
            interval[stream] = ratio(1e6, opts.fps)
        elif gaps.get((stream, 0)):
            interval[stream] = statistics.median(gaps[(stream, 0)])

    over = opts.wire_overhead
    for row in rows:
        row["t_us"] = interval.get(row["stream"])
        got = row.pop("_got")
        last = row.pop("_r_last_minus_s_first", None)
        row["valid"] = 0
        if not got:
            continue
        send, recv = row["send_us"], row["recv_us"]
        row["wait_us"] = row["transit_first_us"] - row["transit_min_us"]
        row["link_time_us"] = last - row["transit_min_us"]
        row["share"] = row["bur"] = ratio(row["link_time_us"], row["t_us"])
        row["stretched"] = int(
            recv > send * (1 + opts.stretch_tol) and recv - send > opts.min_stretch_us
        )
        whole = row["lost_pkts"] == 0
        if (whole or opts.allow_loss) and row["recv_pkts"] >= opts.min_packets:
            row["c_disp_kbps"] = kbps(row["recv_bytes"] - got[0].size + over * (row["recv_pkts"] - 1), recv)
            if row["first_batch_pkts"] < row["recv_pkts"]:
                # A read stamps its packets when it returns: count what arrived after the first.
                after = row["recv_bytes"] - row["first_batch_bytes"]
                after += over * (row["recv_pkts"] - row["first_batch_pkts"])
                row["c_disp_b_kbps"] = kbps(after, recv)
                row["_after"] = after
            if whole:
                row["c_sqp_kbps"] = kbps(row["sent_bytes"] + over * row["sent_pkts"], row["link_time_us"])
            row["c_slope_kbps"] = slope_capacity(got, over)
        row["valid"] = int(
            row["c_disp_b_kbps"] is not None
            and bool(row["stretched"])
            and recv >= opts.min_burst_us
        )
    window_capacity(rows, opts.window_frames)
    held_capacity(rows, opts.window_frames)
    return rows, totals


def baseline_drift(rows):
    """(slope in us per s, range of the minima in us) of the per-second least transit_first."""
    valid = [r for r in rows if r["transit_first_us"] is not None]
    if not valid:
        return None, None
    t0 = min(r["_s_first"] for r in valid)
    buckets = {}
    for r in valid:
        point = ((r["_s_first"] - t0) / 1e9, r["transit_first_us"])
        second = int(point[0])
        if second not in buckets or point[1] < buckets[second][1]:
            buckets[second] = point
    minima = [p[1] for p in buckets.values()]
    return fit_slope(list(buckets.values())), max(minima) - min(minima)


# ---------------------------------------------------------------- summary


def num(value, digits=1):
    return "-" if value is None else f"{value:.{digits}f}"


def pcts(values, points=(10, 50, 90, 99), digits=1):
    values = [v for v in values if v is not None]
    return " ".join(f"p{p}={num(percentile(values, p), digits)}" for p in points)


def batches(packets):
    """Packets grouped by the send call or socket read that stamped them."""
    groups = collections.defaultdict(int)
    for p in packets:
        groups[(p.batch, p.t)] += 1
    return list(groups.values())


def bound_line(values, truth):
    """How often `values` exceed the truth, and how often they fall far under it."""
    line = f"n={len(values):<6}"
    for label, hit in (
        (">+10%", lambda v: v > truth * 1.10),
        (">+25%", lambda v: v > truth * 1.25),
        ("<-25%", lambda v: v < truth * 0.75),
    ):
        share = ratio(sum(map(hit, values)) * 100, len(values))
        line += f"  {label}: {num(share)}%"
    return line


def convergence(rows, truth, start_us):
    """When c_top is first within 10% of the truth, and how often it stays there."""
    held = [r for r in rows if r["c_top_kbps"] is not None]
    near = [abs(r["c_top_kbps"] - truth) <= truth * 0.10 for r in held]
    if True not in near:
        return "never within 10%"
    i = near.index(True)
    later = near[i + 1 :]
    return (
        f"frame {held[i]['frame']}  at {(held[i]['s_first_us'] - start_us) / 1e6:.3f} s  "
        f"later frames within 10%: {num(ratio(sum(later) * 100, len(later)))}% of {len(later)}"
    )


def section(out, title, rows, host_pkts, client_pkts, truth, start_us):
    sent = sum(r["sent_pkts"] for r in rows)
    lost = sum(r["lost_pkts"] for r in rows)
    out.append("")
    out.append(f"== {title} ==")
    out.append(
        f"frames {len(rows)}  bytes {sum(r['sent_bytes'] for r in rows)}  "
        f"loss {num(ratio(lost * 100, sent), 3)}%  "
        f"frames with loss {sum(r['lost_pkts'] > 0 for r in rows)}  "
        f"given up {sum(bool(r['given_up']) for r in rows)}"
    )
    out.append(f"T us       {num(rows[0]['t_us'])}")
    for label, field, digits in (
        ("SEND us", "send_us", 1),
        ("RECV us", "recv_us", 1),
        ("wait us", "wait_us", 1),
        ("share", "share", 3),
    ):
        out.append(f"{label:<10} {pcts((r[field] for r in rows), digits=digits)}")
    out.append(f"{'stretch':<10} {pcts((r['stretch'] for r in rows), (10, 50, 90), 3)}")
    out.append(
        f"share > 1: {sum((r['share'] or 0) > 1 for r in rows)}  "
        f"stretched: {sum(bool(r['stretched']) for r in rows)}"
    )

    per_read = batches(client_pkts)
    per_send = batches(p for p in host_pkts if not p.flags & F_REFUSED)
    reads = collections.defaultdict(dict)
    for p in client_pkts:
        reads[key_of(p)][p.batch] = p.t
    spans = []
    for stamps in reads.values():
        times = sorted(stamps.values())
        spans += [(b - a) / 1000 for a, b in zip(times, times[1:])]
    out.append("-- stamp quality")
    out.append(
        f"packets per client read   {pcts(per_read, (50, 99), 0)} max={max(per_read, default='-')}"
    )
    out.append(
        "client reads per frame    "
        + pcts((r["recv_batches"] for r in rows if r["recv_pkts"]), (50,), 0)
    )
    out.append(
        "packets in first read     " + pcts((r["first_batch_pkts"] for r in rows), (50, 99), 0)
    )
    out.append(f"gap between reads us      {pcts(spans, (50, 99))}")
    out.append(f"pump_delay us             {pcts((p.dt / 1000 for p in client_pkts), (50, 99))}")
    out.append(
        f"packets per host send     {pcts(per_send, (50,), 0)} max={max(per_send, default='-')}"
    )

    out.append("-- capacity kbit/s")
    for name in ("c_disp", "c_disp_b", "c_sqp", "c_slope", "c_sum", "c_line", "c_top", "c_max"):
        subsets = [("all", rows), ("stretched", [r for r in rows if r["stretched"]])]
        # A window pools frames of both sorts, so it has no stretched row.
        for label, chosen in subsets[: 1 if name in ("c_sum", "c_line", "c_top", "c_max") else 2]:
            values = [r[name + "_kbps"] for r in chosen if r[name + "_kbps"] is not None]
            line = f"{name:<8} {label:<10} n={len(values):<6} {pcts(values, (10, 50, 90), 0)}"
            if truth and values:
                errors = [(v - truth) / truth for v in values]
                line += f"  med err {statistics.median(errors) * 100:+.1f}%"
                for band in (10, 25):
                    inside = sum(abs(e) <= band / 100 for e in errors) * 100 / len(errors)
                    line += f"  within {band}%: {inside:.0f}%"
            out.append(line)
    for name in ("pace_obs", "pace_obs_b"):
        values = pcts((r[name + "_kbps"] for r in rows), (10, 50, 90), 0)
        out.append(f"{name:<10} {values}")
    out.append(f"line_a_us  {pcts((r['line_a_us'] for r in rows), (10, 50, 90))}")
    if truth:
        out.append("-- as a bound")
        for name in ("c_disp", "c_disp_b", "c_slope", "c_top", "c_max"):
            subsets = [("all", rows), ("valid", [r for r in rows if r["valid"]])]
            for label, chosen in subsets[: 1 if name in ("c_top", "c_max") else 2]:
                values = [r[name + "_kbps"] for r in chosen if r[name + "_kbps"] is not None]
                out.append(f"{name:<8} {label:<10} {bound_line(values, truth)}")
        out.append("-- convergence")
        out.append(f"c_top      {convergence(rows, truth, start_us)}")


def summary(host, client, rows, totals, truth, per_class=False, overhead=0):
    out = []
    for name, log in (("host", host), ("client", client)):
        wall = datetime.fromtimestamp(log.wall_ns / 1e9, timezone.utc)
        counts = ", ".join(f"{k} {v}" for k, v in sorted(log.counts.items()))
        out.append(f"{name} log: opened {wall:%Y-%m-%dT%H:%M:%SZ} pid {log.pid}; {counts}")
        if log.dropped:
            out.append(f"WARNING: the {name} log dropped {log.dropped} records")
    out.append(
        f"join: sent {totals.sent}  refused {totals.refused}  received {totals.received}  "
        f"lost {totals.lost}  client without host record {totals.orphans}  "
        f"client duplicates {totals.dups}"
        + (f"  host duplicates {totals.host_dups}" if totals.host_dups else "")
    )
    out.append(f"baseline: {'per (stream, probe)' if per_class else 'pooled over all frames'}")
    if overhead:
        out.append(f"wire overhead: {overhead} bytes per packet, counted in every rate")
    streams = sorted({r["stream"] for r in rows})
    for stream in streams:
        for probe, title in ((0, "video"), (1, "probe")):
            chosen = [r for r in rows if (r["stream"], r["probe"]) == (stream, probe)]
            if not chosen:
                continue
            if len(streams) > 1:
                title = f"stream {stream} {title}"
            mine = [
                [p for p in log.packets if (p.stream, p.flags & F_PROBE) == (stream, probe)]
                for log in (host, client)
            ]
            start = min(r["s_first_us"] for r in rows if r["stream"] == stream)
            section(out, title, chosen, mine[0], mine[1], truth, start)
    slope, span = baseline_drift(rows)
    out.append("")
    out.append(f"baseline drift: {num(slope, 2)} us/s, minima range {num(span)} us")
    return "\n".join(out)


def cell(value):
    if value is None:
        return ""
    return f"{value:.3f}" if isinstance(value, float) else value


def write_csv(path, rows):
    with open(path, "w", newline="") as f:
        writer = csv.writer(f)
        writer.writerow(COLUMNS)
        writer.writerows([cell(r[c]) for c in COLUMNS] for r in rows)


def frame_table(rows):
    """The main columns only; --csv has every one."""
    columns = (
        "stream probe frame sent_pkts lost_pkts send_us recv_us wait_us share stretched "
        "c_disp_kbps c_disp_b_kbps c_sqp_kbps c_slope_kbps pace_obs_kbps"
    ).split()
    table = [columns] + [[str(cell(r[c])) or "-" for c in columns] for r in rows]
    widths = [max(map(len, col)) for col in zip(*table)]
    return "\n".join(" ".join(v.rjust(w) for v, w in zip(line, widths)) for line in table)


# ---------------------------------------------------------------- self-test


def selftest(parser):
    failed = []

    def check(name, ok, detail=""):
        print(f"{'ok  ' if ok else 'FAIL'} {name}  {detail}")
        if not ok:
            failed.append(name)

    def run(logs, *args):
        opts = parser.parse_args(list(args))
        host = parse_log(logs[0], HOST, "host")
        client = parse_log(logs[1], CLIENT, "client")
        rows, totals = analyze(host, client, opts)
        summary(host, client, rows, totals, 50000)
        return host, client, rows, totals

    def med(rows, field):
        return statistics.median(r[field] for r in rows if r[field] is not None)

    def near(value, want, tol):
        return value is not None and abs(value - want) <= tol * abs(want)

    rows = run(synth())[2]
    check("slow path: c_disp within 2%", near(med(rows, "c_disp_kbps"), 50000, 0.02))
    check("slow path: c_sqp within 5%", near(med(rows, "c_sqp_kbps"), 50000, 0.05))
    check("slow path: c_slope within 2%", near(med(rows, "c_slope_kbps"), 50000, 0.02))
    check("slow path: every frame stretched", all(r["stretched"] for r in rows))
    check("slow path: wait near 0", max(abs(r["wait_us"]) for r in rows) < 1)
    want = (100 * 1200 * 8 / 50e6) / (1 / 60)
    check("slow path: share", near(med(rows, "share"), want, 0.05), f"{med(rows, 'share'):.3f}")
    check("slow path: SEND is 2 ms", med(rows, "send_us") == 2000)
    check(
        "1 per read: c_disp_b is c_disp",
        all(near(r["c_disp_b_kbps"], r["c_disp_kbps"], 0.001) for r in rows),
    )

    rows = run(synth(cap_bps=10e9))[2]
    check("fast path: RECV is SEND", near(med(rows, "recv_us"), med(rows, "send_us"), 0.02))
    check("fast path: not stretched", not any(r["stretched"] for r in rows))
    check(
        "fast path: c_disp is pace_obs",
        near(med(rows, "c_disp_kbps"), med(rows, "pace_obs_kbps"), 0.02),
    )

    # 80 of 100 packets leave before the last send stamp, 2 ms after the first.
    paced = 80 * 1200 * 8 / 2
    check("fast path: pace_obs_b within 2%", near(med(rows, "pace_obs_b_kbps"), paced, 0.02))

    rows = run(synth(reads=100))[2]
    check(
        "single read: no c_disp_b",
        all(r["recv_batches"] == 1 and r["c_disp_b_kbps"] is None for r in rows),
    )

    queued = synth(frames=150, queue_from=30)
    rows = run(queued)[2]
    check("queue: no wait before it", all(abs(r["wait_us"]) < 1 for r in rows[:30]))
    check("queue: wait 5 ms after it", all(near(r["wait_us"], 5000, 0.01) for r in rows[30:]))
    check("queue: c_disp unchanged", all(near(r["c_disp_kbps"], 50000, 0.02) for r in rows))
    rows = run(queued, "--baseline-window", "1")[2]
    check("queue, 1 s window: wait first", all(near(r["wait_us"], 5000, 0.01) for r in rows[30:80]))
    check("queue, 1 s window: wait gone", all(abs(r["wait_us"]) < 1 for r in rows[95:]))

    lossy = (5, 7)
    rows, totals = run(synth(drop=lossy))[2:]
    hit = [r for r in rows if r["frame"] in lossy]
    check("loss: 10 packets per frame", [r["lost_pkts"] for r in hit] == [10, 10])
    check("loss: total", totals.lost == 20)
    check("loss: first gap at 0.9", all(near(r["first_gap_pos"], 0.9, 0.01) for r in hit))
    check(
        "loss: no capacity sample",
        all(r[c] is None for r in hit for c in ("c_disp_kbps", "c_sqp_kbps", "c_slope_kbps")),
    )
    check("loss: given up", all(r["given_up"] for r in hit))
    check("loss: others have no gap", rows[0]["first_gap_pos"] is None)

    rows = run(synth(drop=lossy), "--allow-loss")[2]
    hit = [r for r in rows if r["frame"] in lossy]
    names = ("c_disp_kbps", "c_disp_b_kbps", "c_slope_kbps")
    check(
        "allow-loss: lossy frames sampled, no c_sqp",
        all(near(r[n], 50000, 0.02) for r in hit for n in names)
        and all(r["c_sqp_kbps"] is None for r in hit),
    )

    # One frame read as 4 + 4 (50 us on) + 4 (950 us on) packets.
    host = pack_header(HOST) + b"".join(pack_packet(0, 1000, n, 0) for n in range(12))
    client = pack_header(CLIENT) + b"".join(
        pack_packet(0, (5_000_000, 5_050_000, 6_000_000)[n // 4], n, n // 4) for n in range(12)
    )
    plain = run((host, client))[2][0]["first_batch_pkts"]
    merged = run((host, client), "--merge-full-reads")[2][0]["first_batch_pkts"]
    check("merge-full-reads: 4 alone, 8 merged", (plain, merged) == (4, 8), f"{plain} {merged}")

    rows = run(synth())[2]
    none = run(synth(), "--min-burst-us", "100000")[2]
    check(
        "min-burst-us: all valid, none above the burst",
        all(r["valid"] == 1 for r in rows) and all(r["valid"] == 0 for r in none),
    )
    check(
        "c_top, c_max: from the 5th valid frame",
        all(r["c_top_kbps"] is None and r["c_max_kbps"] is None for r in rows[:4])
        and all(near(r["c_top_kbps"], 50000, 0.02) and r["c_max_kbps"] >= r["c_top_kbps"] for r in rows[4:])
        and all(r["c_top_kbps"] is None for r in none),
    )
    line = bound_line([100, 115, 130, 70], 100)
    check("as a bound: shares", line.split()[1:] == [">+10%:", "50.0%", ">+25%:", "25.0%", "<-25%:", "25.0%"], line)
    line = convergence(rows, 50000, rows[0]["s_first_us"])
    check("convergence: frame 4 at 4/60 s, stays", line.startswith("frame 4  at 0.067 s") and "100.0%" in line, line)

    rows = run(synth(reads=32))[2]
    check("coarse stamps: 4 reads per frame", all(r["recv_batches"] == 4 for r in rows))
    error = (med(rows, "c_disp_kbps") - 50000) / 50000
    check("coarse stamps: c_disp_b within 5%", near(med(rows, "c_disp_b_kbps"), 50000, 0.05))
    check("coarse stamps: c_disp reported", math.isfinite(error), f"error {error:+.1%}")
    check("coarse stamps: c_slope within 2%", near(med(rows, "c_slope_kbps"), 50000, 0.02))

    rows = run(synth(frames=600, packets=10, drift_ppm=50))[2]
    slope = baseline_drift(rows)[0]
    check("drift: 50 us per second", near(slope, 50, 0.05), f"{slope:.2f}")

    rows = run(synth(overhead=42), "--wire-overhead", "42")[2]
    names = ("c_disp_kbps", "c_disp_b_kbps", "c_sqp_kbps", "c_slope_kbps")
    check("wire overhead: matches truth", all(near(med(rows, n), 50000, 0.05) for n in names))

    rows = run(synth(vary=True, late_last_ns=1_000_000))[2]
    fits = [r["c_line_kbps"] for r in rows if r["c_line_kbps"] is not None]
    low = med(rows, "c_disp_b_kbps")
    check(
        "late last read: c_line within 5%, c_disp_b low",
        len(fits) == len(rows) - 7 and all(near(v, 50000, 0.05) for v in fits) and low < 47500,
        f"c_disp_b {low:.0f}",
    )

    both = synth(frames=4, probes=2)
    rows = run(both, "--baseline-per-class")[2]
    check("per-class baseline: each class starts at 0", all(abs(r["wait_us"]) < 1 for r in rows))

    host_bytes, client_bytes = both
    plain = run((host_bytes, client_bytes))[2]
    video = [r for r in plain if not r["probe"]]
    probe = [r for r in plain if r["probe"]]
    check(
        "probe: separate from video",
        [r["sent_pkts"] for r in video] == [100] * 4
        and [r["sent_pkts"] for r in probe] == [20] * 2
        and [r["frame"] for r in probe] == [0, 1],
    )
    # Frame 9: one packet the socket refused, one sent and received but ignored.
    extra_host = pack_packet(9, 2_000_000_000, 0, 900, F_REFUSED) + pack_packet(
        9, 2_000_000_000, 1, 900
    )
    got = pack_packet(9, OFFSET_NS + 2_003_000_000, 1, 900, F_IGNORED)
    orphan = pack_packet(50, OFFSET_NS + 2_003_000_000, 0, 901)
    unknown = bytes([9]) + bytes(31)
    host, _, rows, totals = run(
        (
            host_bytes + extra_host + unknown + pack_note(7) + bytes(10),
            client_bytes + got + got + orphan + bytes(31),
        )
    )
    nine = next(r for r in rows if r["frame"] == 9)
    check(
        "refused: counted, not sent",
        (totals.refused, nine["sent_pkts"], nine["refused_pkts"], nine["lost_pkts"])
        == (1, 1, 1, 0),
    )
    check("ignored: counts as received", nine["recv_pkts"] == 1)
    check("orphan and duplicate counted", (totals.orphans, totals.dups) == (1, 1))
    check("unknown kind counted", host.counts["unknown"] == 1)
    check("dropped NOTE summed", host.dropped == 7)
    check("truncated record ignored", sum(host.counts.values()) == (len(host_bytes) - 64) // 32 + 4)
    check("one packet: no capacity", nine["c_disp_kbps"] is None and nine["recv_us"] == 0)

    for name, data in (
        ("magic", b"X" + host_bytes[1:]),
        ("version", host_bytes[:8] + b"\x02" + host_bytes[9:]),
        ("record size", host_bytes[:12] + b"\x40" + host_bytes[13:]),
    ):
        try:
            parse_log(data, HOST, "bad")
            check(f"wrong {name} rejected", False)
        except SystemExit as e:
            check(f"wrong {name} rejected", "\n" not in str(e))

    print(f"{len(failed)} failed" if failed else "all checks passed")
    return 1 if failed else 0


# ---------------------------------------------------------------- main


def build_parser():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("host_log", nargs="?")
    ap.add_argument("client_log", nargs="?")
    ap.add_argument("--stream", type=int, help="one stream id (default: all)")
    ap.add_argument("--fps", type=float, help="frame interval 1/fps (default: median video gap)")
    ap.add_argument("--baseline-window", type=float, default=10.0, metavar="SECONDS")
    ap.add_argument("--baseline-per-class", action="store_true", help="per (stream, probe)")
    ap.add_argument("--stretch-tol", type=float, default=0.10)
    ap.add_argument("--min-stretch-us", type=float, default=100)
    ap.add_argument("--min-packets", type=int, default=8)
    ap.add_argument("--truth-kbps", type=float)
    ap.add_argument("--wire-overhead", type=int, default=0, metavar="BYTES")
    ap.add_argument("--window-frames", type=int, default=30, metavar="W")
    ap.add_argument("--allow-loss", action="store_true", help="sample frames with lost packets")
    ap.add_argument("--merge-full-reads", action="store_true", help="first read includes queued ones")
    ap.add_argument("--min-burst-us", type=float, default=1000, metavar="N")
    ap.add_argument("--csv", metavar="PATH")
    ap.add_argument("--frames", type=int, default=0, metavar="N")
    ap.add_argument("--selftest", action="store_true")
    ap.add_argument("--write-synthetic", metavar="DIR", help=argparse.SUPPRESS)
    ap.add_argument("--synthetic-reads", type=int, default=1, help=argparse.SUPPRESS)
    return ap


def main():
    parser = build_parser()
    opts = parser.parse_args()
    if opts.selftest:
        return selftest(parser)
    if opts.write_synthetic:
        os.makedirs(opts.write_synthetic, exist_ok=True)
        logs = synth(frames=180, drop=(5, 7), probes=3, reads=opts.synthetic_reads)
        for name, data in zip(("host.pfpktlog", "client.pfpktlog"), logs):
            with open(os.path.join(opts.write_synthetic, name), "wb") as f:
                f.write(data)
        return 0
    if not opts.host_log or not opts.client_log:
        parser.error("host_log and client_log are required")
    logs = []
    for side, path in ((HOST, opts.host_log), (CLIENT, opts.client_log)):
        try:
            with open(path, "rb") as f:
                log = parse_log(f.read(), side, path)
        except OSError as e:
            sys.exit(f"abr-packet-log: {path}: {e.strerror}")
        if opts.stream is not None:
            log = log._replace(packets=[p for p in log.packets if p.stream == opts.stream])
        logs.append(log)
    rows, totals = analyze(logs[0], logs[1], opts)
    print(
        summary(logs[0], logs[1], rows, totals, opts.truth_kbps, opts.baseline_per_class, opts.wire_overhead)
    )
    if opts.frames > 0:
        print()
        print(frame_table(rows[: opts.frames]))
    if opts.csv:
        write_csv(opts.csv, rows)
    return 0


if __name__ == "__main__":
    sys.exit(main())
