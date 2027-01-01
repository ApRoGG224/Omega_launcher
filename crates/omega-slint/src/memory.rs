// These allocator controls are specific to glibc.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
unsafe extern "C" {
    fn mallopt(param: i32, value: i32) -> i32;
    fn malloc_trim(pad: usize) -> i32;
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
}

pub fn configure() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: called at startup before the runtime or rendering threads exist.
    unsafe {
        mallopt(-8, 2); // M_ARENA_MAX
        mallopt(-1, 128 * 1024); // M_TRIM_THRESHOLD
        mallopt(-3, 64 * 1024); // M_MMAP_THRESHOLD
    }
}

pub fn trim_process_heap() {
    #[cfg(target_os = "macos")]
    // SAFETY: NULL selects all malloc zones, and zero asks for all reclaimable pages.
    unsafe {
        malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
    }

    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: malloc_trim is thread-safe and accepts zero padding.
    unsafe {
        malloc_trim(0);
    }
}

pub fn trim_later() {
    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn_blocking(trim_process_heap);
    }
}
