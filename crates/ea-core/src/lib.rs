// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! EtherAudio core library. See docs/SPEC.md.

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub mod clock;
pub mod hostclock;
pub mod l24;
pub mod ptp;
pub mod ring;
pub mod rtp;
pub mod sap;
pub mod sdp;
pub mod shm;

#[cfg(target_os = "macos")]
pub mod mach_ipc;
