//! Linux memory headroom reading from `/proc/meminfo`.

pub(crate) fn available_memory() -> usize {
    std::fs::read_to_string("/proc/meminfo")
        .ok()
        .map(|text| argus_core::linux::system::parse_proc_meminfo(&text).mem_available)
        .filter(|&v| v > 0)
        .unwrap_or(2 << 30) as usize
}

pub(crate) fn decommit_unused_heaps() {}

pub(crate) fn reduced(available: usize, was_reduced: bool) -> bool {
    if was_reduced {
        available < (512 << 20)
    } else {
        available < (256 << 20)
    }
}

pub(crate) fn release_process_memory() {}
