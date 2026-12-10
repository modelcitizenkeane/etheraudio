// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Test helpers: an in-process (heap) shared memory region.

use std::alloc::{alloc_zeroed, dealloc, Layout};

use ea_core::shm::{ShmView, EA_SHM_TOTAL_SIZE};

/// A heap-allocated, 64-byte aligned region laid out like the real shm.
pub struct TestShm {
    ptr: *mut u8,
    layout: Layout,
    pub view: ShmView,
}

impl TestShm {
    pub fn new() -> TestShm {
        let layout = Layout::from_size_align(EA_SHM_TOTAL_SIZE, 4096).unwrap();
        // SAFETY: nonzero size.
        let ptr = unsafe { alloc_zeroed(layout) };
        assert!(!ptr.is_null());
        // SAFETY: ptr is valid for EA_SHM_TOTAL_SIZE bytes until Drop.
        let mut view = unsafe { ShmView::from_raw(ptr, EA_SHM_TOTAL_SIZE) }.unwrap();
        view.init_header(0x1234_5678_9abc_def0);
        TestShm { ptr, layout, view }
    }
}

impl Drop for TestShm {
    fn drop(&mut self) {
        // SAFETY: allocated in new() with this layout.
        unsafe { dealloc(self.ptr, self.layout) };
    }
}
