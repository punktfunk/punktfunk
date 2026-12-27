#!/usr/bin/env python3
"""Pack the console's sound fonts: one Ogg Opus file each, and the Rust table of its clips.

    python3 scripts/gen-menu-sounds.py <wav folder> <original wav folder> \\
        crates/client/pf-client-core/assets/menu-sounds \\
        crates/client/pf-client-core/src/menu_sound/clips.rs

The WAV folder holds `<font>/<clip>.wav`, 48 kHz stereo 16-bit. The original folder holds the
`launch.wav` a pad's speaker plays. Needs numpy and ffmpeg with libopus. Run `cargo fmt` after.
"""
import sys, wave, subprocess, os
import numpy as np
WAV, ORIG, OUT, TABLE = sys.argv[1:]
FONTS = 'tape chimes bells bowls nebula eternal signal'.split()
CLIPS = ['move_%02d' % n for n in (0, 1, 2, 3, 4, 5, 11, 13, 14, 16, 21, 23, 25)]
CLIPS += [f'{c}_{i}' for c in ('confirm', 'back') for i in range(3)] + ['tab_0', 'tab_1', 'open', 'boundary', 'toggle_on', 'toggle_off']
CLIPS += [f'adjust_{p}' for p in range(0, 101, 10)] + [f'key_{i}' for i in range(4)] + ['hold', 'launch', 'success', 'fail']
PACKET, LEAD, BARS = 960, 4, 24          # 20 ms packets; 80 ms of silence before each clip
def pcm(path):
    w = wave.open(path); assert (w.getframerate(), w.getnchannels(), w.getsampwidth()) == (48000, 2, 2), path
    return np.frombuffer(w.readframes(w.getnframes()), '<i2').reshape(-1, 2)
def shape(x):
    e = np.sqrt((x.astype(float) ** 2).mean(1)); e = e[:np.flatnonzero(e > e.max() * .02)[-1] + 1]
    b = np.array([np.sqrt((s ** 2).mean()) for s in np.array_split(e, BARS)]); return [int(round(v)) for v in (b / b.max()) ** .6 * 100]
os.makedirs(OUT, exist_ok=True); rows, shapes = [], [shape(pcm(f'{ORIG}/launch.wav'))]
for f in FONTS:
    parts, at, row = [], 0, []
    for c in CLIPS:
        x = pcm(f'{WAV}/{f}/{c}.wav'); pad = -len(x) % PACKET
        parts += [np.zeros((LEAD * PACKET, 2), '<i2'), x, np.zeros((pad, 2), '<i2')]
        row.append((at + LEAD, len(x))); at += LEAD + (len(x) + pad) // PACKET
    parts.append(np.zeros((LEAD * PACKET, 2), '<i2'))
    subprocess.run(['ffmpeg', '-v', 'error', '-y', '-f', 's16le', '-ar', '48000', '-ac', '2', '-i', '-', '-c:a', 'libopus', '-b:a', '64k',
        '-frame_duration', '20', '-map_metadata', '-1', '-fflags', '+bitexact', '-f', 'ogg', f'{OUT}/{f}.opus'], input=np.concatenate(parts).tobytes(), check=True)
    rows.append(row); shapes.append(shape(pcm(f'{WAV}/{f}/launch.wav')))
    print(f, len(row), os.path.getsize(f'{OUT}/{f}.opus') // 1024, 'KB')
arr = lambda r: '[' + ', '.join(map(str, r)) + ']'
with open(TABLE, 'w') as o:
    o.write('//! Where each clip stands in its font\'s file. Written by `scripts/gen-menu-sounds.py`.\n\n')
    o.write(f'/// Per font and [`super::Clip`]: the 20 ms packet it starts at, and its length in frames.\npub(super) const SPANS: [[(u32, u32); {len(CLIPS)}]; {len(FONTS)}] = [\n')
    for r in rows: o.write('    ' + arr(r) + ',\n')
    o.write(f'];\n\n/// The loudness of each [`super::Font`]\'s launch cue over its length, in percent.\npub(super) const SHAPES: [[u8; {BARS}]; {len(shapes)}] = [\n')
    for s in shapes: o.write('    ' + arr(s) + ',\n')
    o.write('];\n')
