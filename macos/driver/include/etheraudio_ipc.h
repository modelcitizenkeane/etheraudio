/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

/*
 * etheraudio_ipc.h - Mach IPC used to hand the shared memory region from the
 * engine (etheraudiod) to the driver (docs/SPEC.md §4). Apple platforms only.
 *
 * The Rust mirror is crates/ea-core/src/mach_ipc.rs; sizes and offsets are
 * asserted on both sides.
 *
 * Protocol:
 *   driver                                   engine (launchd MachServices)
 *   bootstrap_look_up(EA_MACH_SERVICE)
 *   send ea_shm_request_t  ---------------->  receive
 *     remote = service (COPY_SEND)
 *     local  = reply port (MAKE_SEND_ONCE)
 *                                             reply ea_shm_reply_t to msgh_remote_port
 *   receive ea_shm_reply_t <----------------    header: MOVE_SEND_ONCE, COMPLEX
 *     (MACH_RCV_TIMEOUT 2000 ms)                entry:  COPY_SEND of the memory entry
 *   mach_vm_map(entry, size, ANYWHERE, RW/RW, VM_INHERIT_NONE)
 */

#ifndef ETHERAUDIO_IPC_H
#define ETHERAUDIO_IPC_H

/* The constants below need no Mach headers, so platform-independent code
 * (DriverCore.hpp and its Linux unit tests) can use them; the message
 * structs further down are Apple only. */

/** launchd Mach service name of the engine's shm server. */
#define EA_MACH_SERVICE "church.thebarn.etheraudio.engine.shm"
/** msgh_id of ea_shm_request_t. */
#define EA_MSG_ID_REQUEST 0x45410001
/** msgh_id of ea_shm_reply_t. */
#define EA_MSG_ID_REPLY 0x45410002

/** Driver-side receive timeout for the reply, milliseconds. */
#define EA_IPC_RCV_TIMEOUT_MS 2000u

/* ea_shm_reply_t.status values (SPEC 4). On any nonzero status the entry
 * descriptor carries MACH_PORT_NULL. Mirrored in mach_ipc.rs, whose tests
 * compare them with this file. */
/** ea_shm_reply_t.status: success, `entry` carries the memory entry. */
#define EA_SHM_STATUS_OK 0
/** ea_shm_reply_t.status: the engine has not initialised the header yet. */
#define EA_SHM_STATUS_NOT_READY 1
/** ea_shm_reply_t.status: unsupported proto_version in the request. */
#define EA_SHM_STATUS_BAD_VERSION 2

#if defined(__APPLE__)

#include <mach/mach.h>
#include <stddef.h>
#include <stdint.h>

#include "etheraudio_shm.h"

/** Request: driver -> engine. */
typedef struct {
    mach_msg_header_t header; /* msgh_id = EA_MSG_ID_REQUEST, local port = reply port (MAKE_SEND_ONCE) */
    uint32_t proto_version;   /* = EA_SHM_VERSION */
} ea_shm_request_t;

/** Reply: engine -> driver. Always complex with exactly one port descriptor;
 *  on error `entry.name` is MACH_PORT_NULL and `status` is nonzero. */
typedef struct {
    mach_msg_header_t header;         /* msgh_id = EA_MSG_ID_REPLY, MACH_MSGH_BITS_COMPLEX */
    mach_msg_body_t body;             /* msgh_descriptor_count = 1 */
    mach_msg_port_descriptor_t entry; /* memory entry send right */
    uint64_t size;                    /* total_size */
    uint32_t shm_version;             /* EA_SHM_VERSION */
    int32_t status;                   /* EA_SHM_STATUS_* (0 ok) */
} ea_shm_reply_t;

/* Receive buffers: message plus the largest trailer the kernel may append. */
typedef struct {
    ea_shm_request_t msg;
    mach_msg_max_trailer_t trailer;
} ea_shm_request_rcv_t;

typedef struct {
    ea_shm_reply_t msg;
    mach_msg_max_trailer_t trailer;
} ea_shm_reply_rcv_t;

/* Layout checks. Mach message types use 4-byte packing; the Rust side uses
 * #[repr(C, packed(4))] and asserts the same numbers. */
#ifdef __cplusplus
#define EA_IPC_STATIC_ASSERT(cond, msg) static_assert(cond, msg)
#else
#define EA_IPC_STATIC_ASSERT(cond, msg) _Static_assert(cond, msg)
#endif

EA_IPC_STATIC_ASSERT(sizeof(mach_msg_header_t) == 24, "mach_msg_header_t");
EA_IPC_STATIC_ASSERT(sizeof(mach_msg_body_t) == 4, "mach_msg_body_t");
EA_IPC_STATIC_ASSERT(sizeof(mach_msg_port_descriptor_t) == 12, "mach_msg_port_descriptor_t");
EA_IPC_STATIC_ASSERT(sizeof(ea_shm_request_t) == 28, "ea_shm_request_t size");
EA_IPC_STATIC_ASSERT(offsetof(ea_shm_request_t, proto_version) == 24, "proto_version");
EA_IPC_STATIC_ASSERT(offsetof(ea_shm_reply_t, body) == 24, "reply body");
EA_IPC_STATIC_ASSERT(offsetof(ea_shm_reply_t, entry) == 28, "reply entry");
EA_IPC_STATIC_ASSERT(offsetof(ea_shm_reply_t, size) == 40, "reply size");
EA_IPC_STATIC_ASSERT(offsetof(ea_shm_reply_t, shm_version) == 48, "reply shm_version");
EA_IPC_STATIC_ASSERT(offsetof(ea_shm_reply_t, status) == 52, "reply status");
EA_IPC_STATIC_ASSERT(sizeof(ea_shm_reply_t) == 56, "ea_shm_reply_t size");

#endif /* __APPLE__ */

#endif /* ETHERAUDIO_IPC_H */
