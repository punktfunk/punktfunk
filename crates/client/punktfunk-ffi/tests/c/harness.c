/*
 * punktfunk C ABI harness.
 *
 * Proves the C ABI links from C and round-trips encoded access units through the full
 * packetize -> FEC -> in-process loopback (with deterministic packet loss) -> FEC
 * recover -> reassemble path, recovering every byte exactly.
 *
 * Build/run: see tests/c/run.sh (also driven by `cargo test --test c_abi`).
 */
#include "punktfunk_core.h"

#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static PunktfunkConfig make_config(uint32_t role, uint32_t drop_period) {
    PunktfunkConfig c;
    memset(&c, 0, sizeof(c));
    c.struct_size = (uint32_t)sizeof(PunktfunkConfig);
    c.role = role;                 /* 0 = host, 1 = client */
    c.fec_scheme = 0;              /* GF(2^8) */
    c.fec_percent = 25;
    c.max_data_per_block = 64;
    c.shard_payload = 1024;
    c.max_frame_bytes = 8 * 1024 * 1024;
    c.loopback_drop_period = drop_period;
    return c;
}

int main(void) {
    printf("punktfunk C ABI harness (abi_version=%u)\n", punktfunk_abi_version());

    /* PunktfunkConnectOpts and the VR structs: the C compiler agrees with Rust's const-asserted
     * layout, with no tail padding, so an appended field never lands in bytes an
     * older caller's sizeof covered. The size-prefix guard rejects an undersized struct as a
     * status, not a read. Only the `cargo test --test c_abi` build defines
     * PUNKTFUNK_FEATURE_QUIC; run.sh builds default features and skips this block. */
#ifdef PUNKTFUNK_FEATURE_QUIC
    if (sizeof(PunktfunkConnectOpts) != (sizeof(void *) == 8 ? 408u : 312u)
        || offsetof(PunktfunkConnectOpts, video_fit) != (sizeof(void *) == 8 ? 100u : 72u)
        || offsetof(PunktfunkConnectOpts, delivery_flags) != (sizeof(void *) == 8 ? 121u : 85u)
        || offsetof(PunktfunkConnectOpts, profile_id) != (sizeof(void *) == 8 ? 128u : 92u)
        || offsetof(PunktfunkConnectOpts, pyrowave_bpp_x100) != (sizeof(void *) == 8 ? 136u : 96u)
        || offsetof(PunktfunkConnectOpts, on_pending) != (sizeof(void *) == 8 ? 144u : 104u)
        || offsetof(PunktfunkConnectOpts, screens) != (sizeof(void *) == 8 ? 160u : 112u)
        || offsetof(PunktfunkConnectOpts, unlock) != (sizeof(void *) == 8 ? 176u : 124u)
        || offsetof(PunktfunkConnectOpts, prompts_unlock) != (sizeof(void *) == 8 ? 184u : 128u)
        || offsetof(PunktfunkConnectOpts, view_width) != (sizeof(void *) == 8 ? 192u : 136u)
        || offsetof(PunktfunkConnectOpts, screen_views) != (sizeof(void *) == 8 ? 200u : 144u)
        || offsetof(PunktfunkConnectOpts, host_screen) != (sizeof(void *) == 8 ? 208u : 148u)
        || offsetof(PunktfunkConnectOpts, refresh_mhz) != (sizeof(void *) == 8 ? 216u : 152u)
        || offsetof(PunktfunkConnectOpts, display_width_mm) != (sizeof(void *) == 8 ? 220u : 156u)
        || offsetof(PunktfunkConnectOpts, screen_areas) != (sizeof(void *) == 8 ? 224u : 160u)
        || offsetof(PunktfunkConnectOpts, pq_cert_pem) != (sizeof(void *) == 8 ? 232u : 164u)
        || offsetof(PunktfunkConnectOpts, pq_pin_confirmed) != (sizeof(void *) == 8 ? 256u : 176u)
        || offsetof(PunktfunkConnectOpts, monitor_width_mm) != (sizeof(void *) == 8 ? 258u : 178u)
        || offsetof(PunktfunkConnectOpts, vr_projection) != (sizeof(void *) == 8 ? 264u : 184u)
        || offsetof(PunktfunkConnectOpts, vr_headset) != (sizeof(void *) == 8 ? 356u : 276u)
        || offsetof(PunktfunkConnectOpts, invite_server) != (sizeof(void *) == 8 ? 360u : 280u)
        || offsetof(PunktfunkConnectOpts, vr_strongest_shape) != (sizeof(void *) == 8 ? 384u : 292u)
        || offsetof(PunktfunkConnectOpts, take_over) != (sizeof(void *) == 8 ? 392u : 300u)
        || offsetof(PunktfunkConnectOpts, cancel) != (sizeof(void *) == 8 ? 400u : 308u)
        || sizeof(PunktfunkVrState) != 336u || offsetof(PunktfunkVrState, head) != 24u
        || offsetof(PunktfunkVrState, eyes) != 192u || offsetof(PunktfunkVrState, left) != 232u
        || offsetof(PunktfunkVrState, eyes_ns) != 328u
        || offsetof(PunktfunkVrRenderPose, gaze_wanted) != 37u
        || sizeof(PunktfunkVrController) != 48u
        || offsetof(PunktfunkVrController, reported_ns) != 16u
        || sizeof(PunktfunkVrOutput) != 32u || offsetof(PunktfunkVrOutput, trigger_effect) != 20u
        || sizeof(PunktfunkPsvr2Report) != 88u || offsetof(PunktfunkPsvr2Report, due_ns) != 80u
        || sizeof(PunktfunkVrRenderPose) != 48u || offsetof(PunktfunkVrRenderPose, shape) != 40u
        || sizeof(PunktfunkPsvr2Pose) != 72u
        || sizeof(PunktfunkPsvr2Gaze) != 84u || sizeof(PunktfunkPsvr2Distortion) != 36u
        || sizeof(PunktfunkProfileUnlock) != (sizeof(void *) == 8 ? 40u : 24u)
        || sizeof(PunktfunkScreen) != 24u || sizeof(PunktfunkScreenView) != 8u
        || sizeof(PunktfunkScreenArea) != 20u) {
        fprintf(stderr, "FAIL: PunktfunkConnectOpts is %zu bytes, video_fit at %zu, delivery_flags at %zu, profile_id at %zu, pyrowave_bpp_x100 at %zu, on_pending at %zu, screens at %zu, unlock at %zu, view_width at %zu, screen_views at %zu, host_screen at %zu, refresh_mhz at %zu, display_width_mm at %zu; PunktfunkScreen is %zu, PunktfunkProfileUnlock %zu\n",
                sizeof(PunktfunkConnectOpts), offsetof(PunktfunkConnectOpts, video_fit),
                offsetof(PunktfunkConnectOpts, delivery_flags),
                offsetof(PunktfunkConnectOpts, profile_id),
                offsetof(PunktfunkConnectOpts, pyrowave_bpp_x100),
                offsetof(PunktfunkConnectOpts, on_pending),
                offsetof(PunktfunkConnectOpts, screens), offsetof(PunktfunkConnectOpts, unlock),
                offsetof(PunktfunkConnectOpts, view_width),
                offsetof(PunktfunkConnectOpts, screen_views),
                offsetof(PunktfunkConnectOpts, host_screen),
                offsetof(PunktfunkConnectOpts, refresh_mhz),
                offsetof(PunktfunkConnectOpts, display_width_mm),
                sizeof(PunktfunkScreen), sizeof(PunktfunkProfileUnlock));
        return 1;
    }
    /* A null connection is a status for the ML-DSA-87 pin, as for any getter. */
    if (punktfunk_connection_pq_pin(NULL, NULL, NULL) != PUNKTFUNK_STATUS_NULL_POINTER) {
        fprintf(stderr, "FAIL: punktfunk_connection_pq_pin(NULL) is not NULL_POINTER\n");
        return 1;
    }
    /* A null connection is a status for the screens-with-areas ask. */
    if (punktfunk_connection_request_screens_areas(NULL, NULL, NULL, NULL, 0)
        != PUNKTFUNK_STATUS_NULL_POINTER) {
        fprintf(stderr, "FAIL: punktfunk_connection_request_screens_areas on a null connection\n");
        return 1;
    }
    /* A null connection is a status for the mode-and-view ask too. */
    if (punktfunk_connection_request_mode_view(NULL, 2048, 1152, 60, 1366, 768)
        != PUNKTFUNK_STATUS_NULL_POINTER) {
        fprintf(stderr, "FAIL: punktfunk_connection_request_mode_view on a null connection\n");
        return 1;
    }
    /* And for the exact-rate ask and its read-back. */
    uint32_t mhz = 0;
    if (punktfunk_connection_request_mode_exact(NULL, 2048, 1152, 59940, true, 0, 0)
            != PUNKTFUNK_STATUS_NULL_POINTER
        || punktfunk_connection_refresh_mhz(NULL, &mhz) != PUNKTFUNK_STATUS_NULL_POINTER) {
        fprintf(stderr, "FAIL: an exact-rate call on a null connection\n");
        return 1;
    }
    /* And for the ask that names the picture's size on the glass. */
    if (punktfunk_connection_request_mode_sized(NULL, 2048, 1152, 59940, true, 0, 0, 286, 179)
        != PUNKTFUNK_STATUS_NULL_POINTER) {
        fprintf(stderr, "FAIL: punktfunk_connection_request_mode_sized on a null connection\n");
        return 1;
    }
    /* And for the ask that names the picture's monitor as well. */
    if (punktfunk_connection_request_mode_on_monitor(NULL, 2048, 1152, 59940, true, 0, 0, 286,
                                                      179, 929, 392)
        != PUNKTFUNK_STATUS_NULL_POINTER) {
        fprintf(stderr, "FAIL: punktfunk_connection_request_mode_on_monitor on a null connection\n");
        return 1;
    }
    /* And for the statistics panel and the battery it shows. */
    if (punktfunk_connection_hud_battery(NULL, -1, false) != PUNKTFUNK_STATUS_NULL_POINTER
        || punktfunk_connection_hud_panel(NULL, 2, false, NULL, NULL, 0, NULL)
            != PUNKTFUNK_STATUS_NULL_POINTER) {
        fprintf(stderr, "FAIL: a statistics panel call on a null connection\n");
        return 1;
    }
    if (punktfunk_connection_request_screens_view(NULL, NULL, NULL, 0)
        != PUNKTFUNK_STATUS_NULL_POINTER) {
        fprintf(stderr, "FAIL: punktfunk_connection_request_screens_view on a null connection\n");
        return 1;
    }
    {
        /* A refusal's message links from C: none on this thread is empty, a null connection a
         * status. */
        char said[1024] = "unwritten";
        if (punktfunk_connect_refusal_message(said, sizeof said) != PUNKTFUNK_STATUS_OK
            || said[0] != 0
            || punktfunk_connection_end_reject_message(NULL, said, sizeof said)
                   != PUNKTFUNK_STATUS_NULL_POINTER) {
            fprintf(stderr, "FAIL: the refusal message calls\n");
            return 1;
        }
    }
    {
        /* The role echo reads from C as two plain bytes with named values. */
        uint8_t role = 0, reason = 0;
        if (punktfunk_connection_screen_role(NULL, &role) != PUNKTFUNK_STATUS_NULL_POINTER
            || punktfunk_connection_screen_role_reason(NULL, &reason)
                   != PUNKTFUNK_STATUS_NULL_POINTER
            || PUNKTFUNK_SCREEN_ROLE_SECOND != 3 || PUNKTFUNK_SCREEN_ROLE_REASON_NO_MONITORS != 4) {
            fprintf(stderr, "FAIL: the screen role accessors or their values\n");
            return 1;
        }
    }
    {
        /* The unlock message builds from C and refuses an uppercase seat id. */
        uint8_t challenge[32] = {0}, fp[32] = {0}, msg[PUNKTFUNK_UNLOCK_MESSAGE_LEN];
        if (punktfunk_profile_unlock_message(challenge, "0123456789abcdef0123456789abcdef", fp, fp, msg)
                != PUNKTFUNK_STATUS_OK
            || punktfunk_profile_unlock_message(challenge, "0123456789ABCDEF0123456789abcdef", fp, fp, msg)
                != PUNKTFUNK_STATUS_INVALID_ARG) {
            fprintf(stderr, "FAIL: punktfunk_profile_unlock_message\n");
            return 1;
        }
    }
    {
        /* A typed close outranks the reason, and a budget's first wait is at once. */
        PunktfunkRedial *r = punktfunk_redial_new();
        int64_t first = punktfunk_redial_next_ms(r);
        punktfunk_redial_streamed(r);
        punktfunk_redial_free(r);
        if (punktfunk_end_class(PUNKTFUNK_END_REASON_LOST, 0) != PUNKTFUNK_END_CLASS_LOST
            || punktfunk_end_class(PUNKTFUNK_END_REASON_HOST_ERROR,
                                   PUNKTFUNK_STATUS_REJECTED_ACCESS_EXPIRED)
                   != PUNKTFUNK_END_CLASS_ACCESS_EXPIRED
            || first != 0 || punktfunk_redial_next_ms(NULL) != -1) {
            fprintf(stderr, "FAIL: punktfunk_end_class or the redial budget\n");
            return 1;
        }
    }
    {
        /* The screen calls link from C; a null connection is a status and writes nothing. */
        PunktfunkScreen screens[PUNKTFUNK_SCREENS_MAX];
        PunktfunkFrame frame;
        uintptr_t count = 7;
        uint32_t generation = 7;
        memset(screens, 0, sizeof(screens));
        if (punktfunk_connection_screen_layout(NULL, screens, PUNKTFUNK_SCREENS_MAX, &count,
                                               &generation) != PUNKTFUNK_STATUS_NULL_POINTER
            || punktfunk_connection_request_screens(NULL, screens, 2) != PUNKTFUNK_STATUS_NULL_POINTER
            || punktfunk_connection_request_screen_keyframe(NULL, 1) != PUNKTFUNK_STATUS_NULL_POINTER
            || punktfunk_connection_next_screen_au(NULL, 1, &frame, 0) != PUNKTFUNK_STATUS_NULL_POINTER
            || count != 7 || generation != 7) {
            fprintf(stderr, "FAIL: screen calls on a null connection\n");
            return 1;
        }
    }
    /* The PyroWave quality row's rate and warning: 4K120 at 1.6 bits per pixel on an unknown link. */
    {
        char line[160];
        uint32_t kbps = punktfunk_pyrowave_kbps(3840, 2160, 120, false, 8, 160);
        if (kbps != 1592524u
            || punktfunk_pyrowave_link_warning(kbps, PUNKTFUNK_IFACE_KIND_UNKNOWN, 0, line, sizeof(line))
                   != PUNKTFUNK_STATUS_OK
            || strstr(line, "1.6 Gbit/s") == NULL) {
            fprintf(stderr, "FAIL: PyroWave quality priced %u kbps, warned \"%s\"\n", (unsigned)kbps, line);
            return 1;
        }
    }
    {
        PunktfunkConnectOpts o;
        int32_t st = 0;
        memset(&o, 0, sizeof(o));
        o.struct_size = 4; /* below the frozen minimum size */
        if (punktfunk_connect_opts(&o, NULL, &st) != NULL || st != PUNKTFUNK_STATUS_INVALID_ARG) {
            fprintf(stderr, "FAIL: undersized connect opts accepted (st=%d)\n", (int)st);
            return 1;
        }
    }
    {
        /* The recovery reports link from C; a null connection is a status and writes nothing. */
        bool admit = true, hold = true;
        uint32_t gap = 7;
        if (punktfunk_connection_recovery_on_frame(NULL, 1, true, 0, &admit, &gap)
                != PUNKTFUNK_STATUS_NULL_POINTER
            || punktfunk_connection_recovery_on_decoded(
                   NULL, 0, false, PUNKTFUNK_ANCHOR_EVIDENCE_UNAVAILABLE, 0, &hold, NULL)
                != PUNKTFUNK_STATUS_NULL_POINTER
            || punktfunk_connection_recovery_on_no_output(NULL) != PUNKTFUNK_STATUS_NULL_POINTER
            || punktfunk_connection_recovery_lost(NULL) != PUNKTFUNK_STATUS_NULL_POINTER
            || punktfunk_connection_recovery_reset(NULL) != PUNKTFUNK_STATUS_NULL_POINTER
            || !admit || !hold || gap != 7) {
            fprintf(stderr, "FAIL: recovery reports on a null connection\n");
            return 1;
        }
    }
#endif

    {
        PunktfunkH265Concealer *concealer = punktfunk_h265_concealer_new();
        PunktfunkConcealment kind = PUNKTFUNK_CONCEALMENT_INTACT;
        uint8_t byte = 0;
        uint8_t *out = NULL;
        uintptr_t out_len = 0;
        PunktfunkStatus status = punktfunk_h265_concealer_conceal(
            concealer, &byte, SIZE_MAX, &kind, &out, &out_len);
        if (status != PUNKTFUNK_STATUS_INVALID_ARG) {
            fprintf(stderr, "FAIL: unrepresentable concealer input accepted (st=%d)\n",
                    (int)status);
            return 1;
        }
        punktfunk_h265_concealer_free(concealer);
    }

    {
        /* After a gap the rule withholds until the anchor, and refuses an unknown verdict. */
        AuAdmission *admit = punktfunk_au_admission_new();
        bool gap_held = false, anchor_held = true, ask = true;
        PunktfunkStatus s1 = punktfunk_au_admission_note(
            admit, 4, 1, 0, true, PUNKTFUNK_CONCEALED_NONE, &gap_held, &ask);
        PunktfunkStatus s2 = punktfunk_au_admission_note(
            admit, 5, 0, PUNKTFUNK_USER_FLAG_RECOVERY_ANCHOR, true, PUNKTFUNK_CONCEALED_NONE,
            &anchor_held, NULL);
        PunktfunkStatus s3 = punktfunk_au_admission_note(admit, 6, 0, 0, true, 7, NULL, NULL);
        if (s1 != PUNKTFUNK_STATUS_OK || s2 != PUNKTFUNK_STATUS_OK || !gap_held || ask
            || anchor_held || s3 != PUNKTFUNK_STATUS_INVALID_ARG) {
            fprintf(stderr, "FAIL: admission rule (st=%d/%d/%d)\n", (int)s1, (int)s2, (int)s3);
            return 1;
        }
        punktfunk_au_admission_free(admit);
    }

    {
        /* A 320x180 Main-profile sequence-header OBU parses; a cut one does not. */
        static const uint8_t seq[] = {0x0a, 0x0b, 0x00, 0x00, 0x00, 0x04, 0x3c,
                                      0xfe, 0xcc, 0x4a, 0xf9, 0x00, 0x40};
        PunktfunkAv1SequenceInfo info;
        PunktfunkStatus s1 = punktfunk_av1_sequence_info(seq, sizeof seq, &info);
        PunktfunkStatus s2 = punktfunk_av1_sequence_info(seq, sizeof seq - 1, &info);
        if (s1 != PUNKTFUNK_STATUS_OK || info.max_width != 320 || info.max_height != 180
            || s2 != PUNKTFUNK_STATUS_INVALID_ARG) {
            fprintf(stderr, "FAIL: av1 sequence info (st=%d/%d)\n", (int)s1, (int)s2);
            return 1;
        }
    }

    const uint32_t DROP_PERIOD = 8;   /* drop 1 of every 8 packets */
    PunktfunkConfig host_cfg = make_config(0, DROP_PERIOD);
    PunktfunkConfig client_cfg = make_config(1, DROP_PERIOD);

    PunktfunkSession *host = NULL;
    PunktfunkSession *client = NULL;
    PunktfunkStatus rc = punktfunk_test_loopback_pair(&host_cfg, &client_cfg, &host, &client);
    if (rc != PUNKTFUNK_STATUS_OK || !host || !client) {
        fprintf(stderr, "FAIL: loopback_pair rc=%d\n", (int)rc);
        return 1;
    }

    const size_t FRAME_LEN = 200000;  /* ~196 shards across 4 FEC blocks */
    const int FRAMES = 4;
    uint8_t *buf = (uint8_t *)malloc(FRAME_LEN);
    if (!buf) { fprintf(stderr, "FAIL: oom\n"); return 1; }

    int failures = 0;
    for (int f = 0; f < FRAMES; f++) {
        for (size_t i = 0; i < FRAME_LEN; i++) {
            buf[i] = (uint8_t)((i * 131u) + (unsigned)f * 17u);
        }

        rc = punktfunk_host_submit_frame(host, buf, FRAME_LEN, (uint64_t)f * 1000000u, 0);
        if (rc != PUNKTFUNK_STATUS_OK) {
            fprintf(stderr, "FAIL: submit frame %d rc=%d\n", f, (int)rc);
            failures++;
            continue;
        }

        PunktfunkFrame out;
        memset(&out, 0, sizeof(out));
        rc = punktfunk_client_poll_frame(client, &out);
        if (rc != PUNKTFUNK_STATUS_OK) {
            fprintf(stderr, "FAIL: poll frame %d rc=%d (expected recovery)\n", f, (int)rc);
            failures++;
            continue;
        }
        if (out.len != FRAME_LEN || memcmp(out.data, buf, FRAME_LEN) != 0) {
            fprintf(stderr, "FAIL: frame %d mismatch (len=%zu want=%zu)\n",
                    f, (size_t)out.len, FRAME_LEN);
            failures++;
            continue;
        }
        if (out.frame_index != (uint32_t)f) {
            fprintf(stderr, "FAIL: frame %d wrong index %u\n", f, out.frame_index);
            failures++;
        }
    }

    PunktfunkStats st;
    memset(&st, 0, sizeof(st));
    punktfunk_get_stats(client, &st);
    printf("client stats: completed=%llu recovered_shards=%llu dropped_pkts=%llu rx_pkts=%llu\n",
           (unsigned long long)st.frames_completed,
           (unsigned long long)st.fec_recovered_shards,
           (unsigned long long)st.packets_dropped,
           (unsigned long long)st.packets_received);

    if (st.fec_recovered_shards == 0) {
        fprintf(stderr, "FAIL: expected FEC to recover lost shards, but recovered 0\n");
        failures++;
    }

    free(buf);
    punktfunk_session_free(host);
    punktfunk_session_free(client);

    if (failures == 0) {
        printf("PASS: %d frames round-tripped byte-exact through lossy loopback\n", FRAMES);
        return 0;
    }
    fprintf(stderr, "FAILED with %d errors\n", failures);
    return 1;
}
