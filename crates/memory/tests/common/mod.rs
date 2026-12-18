use memory::{regions, windows as win};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};
use windows::core::Interface;

/// What the GPU reads at console address `va`, `size` bytes, copied out of its window.
pub fn gpu_read(va: u64, size: u64) -> Vec<u32> {
    let d = &base::gpu::gpu().expect("a D3D12 card").device;
    let (window, offset) = win::locate(va).expect("a window");
    unsafe {
        let queue: ID3D12CommandQueue = d.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() }).unwrap();
        let props = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
        let mut desc = regions::buffer_desc(size);
        desc.Flags = D3D12_RESOURCE_FLAG_NONE;
        let mut out: Option<ID3D12Resource> = None;
        d.CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut out).unwrap();
        let out = out.unwrap();
        let allocator: ID3D12CommandAllocator = d.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
        let list: ID3D12GraphicsCommandList = d.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).unwrap();
        list.CopyBufferRegion(&out, 0, &window, offset, size);
        list.Close().unwrap();
        queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
        let fence: ID3D12Fence = d.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        queue.Signal(&fence, 1).unwrap();
        let event = CreateEventW(None, false, false, None).unwrap();
        fence.SetEventOnCompletion(1, event).unwrap();
        WaitForSingleObject(event, INFINITE);
        let mut p = std::ptr::null_mut();
        out.Map(0, None, Some(&mut p)).unwrap();
        std::slice::from_raw_parts(p as *const u32, size as usize / 4).to_vec()
    }
}
