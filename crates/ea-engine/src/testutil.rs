// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Test helpers: an in-process (heap) shared memory region.

use std::alloc::{alloc_zeroed, dealloc, Layout};

use ea_core::shm::{total_size, ShmView};

/// A heap-allocated, page aligned region laid out like the real shm.
pub struct TestShm {
    ptr: *mut u8,
    layout: Layout,
    pub view: ShmView,
}

impl TestShm {
    /// A region with `p` play and `r` rec channels.
    pub fn new(p: u32, r: u32) -> TestShm {
        let size = total_size(p, r);
        let layout = Layout::from_size_align(size, 4096).unwrap();
        // SAFETY: nonzero size.
        let ptr = unsafe { alloc_zeroed(layout) };
        assert!(!ptr.is_null());
        // SAFETY: ptr is valid for `size` bytes until Drop.
        let mut view = unsafe { ShmView::from_raw(ptr, size) }.unwrap();
        view.init_header(0x1234_5678_9abc_def0, p, r, 240, 240);
        TestShm { ptr, layout, view }
    }
}

impl Drop for TestShm {
    fn drop(&mut self) {
        // SAFETY: allocated in new() with this layout.
        unsafe { dealloc(self.ptr, self.layout) };
    }
}
