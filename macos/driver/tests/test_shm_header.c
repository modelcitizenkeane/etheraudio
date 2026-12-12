/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

/*
 * C11 check of include/etheraudio_shm.h: the header's _Static_asserts run at
 * compile time; this program additionally checks the layout at run time and
 * exercises the C11 atomics on a header in memory.
 *
 *   clang -std=c11 -Wall -Wextra -pedantic -Iinclude tests/test_shm_header.c
 */

#include "etheraudio_shm.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int failures = 0;

#define CHECK(cond)                                                            \
    do {                                                                       \
        if (!(cond)) {                                                         \
            failures++;                                                        \
            fprintf(stderr, "%s:%d: CHECK failed: %s\n", __FILE__, __LINE__, #cond); \
        }                                                                      \
    } while (0)

int main(void)
{
    CHECK(sizeof(ea_shm_header_t) == 4096);
    CHECK(offsetof(ea_shm_header_t, engine_state) == 64);
    CHECK(offsetof(ea_shm_header_t, clock_seq) == 128);
    CHECK(offsetof(ea_shm_header_t, rec_zeroed_until) == 208);
    CHECK(offsetof(ea_shm_header_t, play_valid_from) == 216);
    CHECK(offsetof(ea_shm_header_t, play_epoch) == 224);
    CHECK(EA_PLAY_VALID_FRAMES == 10240u);
    CHECK(EA_PLAY_WINDOW_CLOSED == UINT64_MAX);
    CHECK(EA_SHM_VERSION == 2u);
    CHECK(EA_MIN_CHANNELS == 1u && EA_MAX_CHANNELS == 256u && EA_DEFAULT_CHANNELS == 64u);

    /* v2 header fields (SPEC 3). */
    CHECK(offsetof(ea_shm_header_t, rec_latency_frames) == 228);
    CHECK(offsetof(ea_shm_header_t, play_latency_frames) == 232);
    CHECK(offsetof(ea_shm_header_t, safety_offset_frames) == 236);
    CHECK(offsetof(ea_shm_header_t, driver_channels_play) == 240);
    CHECK(offsetof(ea_shm_header_t, driver_channels_rec) == 244);
    CHECK(offsetof(ea_shm_header_t, driver_rec_latency_frames) == 248);
    CHECK(offsetof(ea_shm_header_t, driver_flags) == 252);
    CHECK(offsetof(ea_shm_header_t, driver_play_latency_frames) == 256);

    /* Geometry table (SPEC 3). */
    CHECK(ea_shm_ring_bytes(1) == 65536u);
    CHECK(ea_shm_rec_ring_offset(1) == 69632u && ea_shm_total_size(1, 1) == 135168u);
    CHECK(ea_shm_rec_ring_offset(2) == 135168u && ea_shm_total_size(2, 2) == 266240u);
    CHECK(ea_shm_rec_ring_offset(64) == 4198400u && ea_shm_total_size(64, 64) == 8392704u);
    CHECK(ea_shm_rec_ring_offset(128) == 8392704u && ea_shm_total_size(128, 32) == 10489856u);
    CHECK(ea_shm_rec_ring_offset(256) == 16781312u && ea_shm_total_size(256, 256) == 33558528u);
    CHECK(ea_shm_total_size(1, 1) == EA_SHM_MIN_TOTAL_SIZE);
    CHECK(ea_shm_total_size(256, 256) == EA_SHM_MAX_TOTAL_SIZE);
    {
        uint32_t p;
        for (p = 1; p <= 256; p++) {
            CHECK((ea_shm_rec_ring_offset(p) & 63u) == 0);
        }
    }

    ea_shm_header_t* h = (ea_shm_header_t*)calloc(1, sizeof(ea_shm_header_t));
    if (!h) {
        return 2;
    }
    atomic_store_explicit(&h->magic, EA_SHM_MAGIC, memory_order_release);
    atomic_store_explicit(&h->play_written_until, 12345u, memory_order_release);
    atomic_fetch_add_explicit(&h->clock_seq, 1u, memory_order_relaxed);
    CHECK(atomic_load_explicit(&h->magic, memory_order_acquire) == EA_SHM_MAGIC);
    CHECK(atomic_load_explicit(&h->play_written_until, memory_order_acquire) == 12345u);
    CHECK(atomic_load_explicit(&h->clock_seq, memory_order_relaxed) == 1u);
    atomic_store_explicit(&h->driver_play_latency_frames, 96u, memory_order_release);
    atomic_store_explicit(&h->driver_flags, EA_DRIVER_FLAG_REPORTED, memory_order_release);
    atomic_store_explicit(&h->rec_latency_frames, EA_DEFAULT_REC_LATENCY_FRAMES, memory_order_release);

    /* Byte-level check against the SPEC offsets. */
    const unsigned char* raw = (const unsigned char*)h;
    unsigned char magic[4];
    memcpy(magic, raw, 4);
    CHECK(memcmp(magic, "EAH1", 4) == 0);
    uint64_t pwu;
    memcpy(&pwu, raw + 192, 8);
    CHECK(pwu == 12345u);
    {
        uint32_t v;
        memcpy(&v, raw + 256, 4);
        CHECK(v == 96u);
        memcpy(&v, raw + 252, 4);
        CHECK(v == 2u);
        memcpy(&v, raw + 228, 4);
        CHECK(v == 240u);
    }
    free(h);

    if (failures) {
        fprintf(stderr, "%d checks FAILED\n", failures);
        return 1;
    }
    printf("test_shm_header (C11): all checks passed\n");
    return 0;
}
