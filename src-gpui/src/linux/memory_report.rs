//! Linux stub for process memory diagnostics reporting.

use argus_core::diagnostics::memory::Estimate;
use std::time::Instant;

pub(crate) mod allocator {
    use std::alloc::{GlobalAlloc, Layout, System};

    pub struct CountingAllocator;

    impl CountingAllocator {
        pub const fn new() -> Self {
            Self
        }
        pub fn register(&'static self) {}
    }

    unsafe impl GlobalAlloc for CountingAllocator {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            unsafe { System.alloc(layout) }
        }
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            unsafe { System.dealloc(ptr, layout) }
        }
        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            unsafe { System.alloc_zeroed(layout) }
        }
        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            unsafe { System.realloc(ptr, layout, new_size) }
        }
    }
}

pub(crate) struct HostStats {
    pub metadata: Option<[Estimate; 2]>,
    pub services: Option<Estimate>,
    pub taskbar: usize,
}

type UiSizes = [(&'static str, Option<Estimate>); 10];

pub(crate) fn publish_ui(_sizes: UiSizes) {}
pub(crate) fn start<F: Fn() -> HostStats + Send + 'static>(_started: Instant, _stats: F) {}
pub(crate) fn finish() {}
pub(crate) fn follow(_visible: bool) {}
pub(crate) fn message(_name: &str) {}
pub(crate) fn monitors(_taskbar: bool, _desk: bool, _tray: bool) {}
pub(crate) fn page(_page: argus_view_logic::page::Page) {}
pub(crate) fn window(_label: &str) {}
