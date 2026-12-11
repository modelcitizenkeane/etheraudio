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
    CHECK(EA_SHM_TOTAL_SIZE == 8392704u);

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

    /* Byte-level check against the SPEC offsets. */
    const unsigned char* raw = (const unsigned char*)h;
    unsigned char magic[4];
    memcpy(magic, raw, 4);
    CHECK(memcmp(magic, "EAH1", 4) == 0);
    uint64_t pwu;
    memcpy(&pwu, raw + 192, 8);
    CHECK(pwu == 12345u);
    free(h);

    if (failures) {
        fprintf(stderr, "%d checks FAILED\n", failures);
        return 1;
    }
    printf("test_shm_header (C11): all checks passed\n");
    return 0;
}
