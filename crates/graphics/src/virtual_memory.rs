//! `d3d12_xs.dll`: the three functions the game imports (everything else is reached through the device's
//! function tables).

/// `D3D12XBOX_VIRTUAL_MEMORY_CONFIGURATION`: flags, page table size, frame buffer preserve size, then the
/// valid graphics address range (out).
#[repr(C)]
struct VirtualMemory {
    flags: u32,
    page_table_4mb_pages: u32,
    preserve_bytes: u32,
    minimum: u64,
    maximum: u64,
}

/// Nothing to configure on PC: graphics addresses are the PC device's. The range is the one the console gives
/// (graphics addresses start at 2 GiB).
#[unsafe(export_name = "D3D12ConfigureVirtualMemoryX")]
extern "system" fn configure_virtual_memory(config: *mut VirtualMemory) -> i32 {
    // SAFETY: the game passes its configuration structure.
    if let Some(c) = unsafe { config.as_mut() } {
        c.minimum = 0x8000_0000;
        c.maximum = 0x0000_7FFF_FFFF_FFFF;
    }
    0
}
