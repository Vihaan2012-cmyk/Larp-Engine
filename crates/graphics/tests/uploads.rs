//! On the card: texels the game writes into a texture's console memory, in the console layout, reach the PC
//! texture placed there.

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};
use windows::core::Interface;

use graphics::resources;
use textures::xg::Layout;

#[test]
fn written_texels_reach_the_texture() {
    let (w, h) = (64u32, 32u32);
    let desc = D3D12_RESOURCE_DESC1 {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: w as u64,
        Height: h,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_R8G8B8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT(0x100),
        ..Default::default()
    };
    let layout = Layout::new(&graphics::uploads::xg_desc(&desc)).unwrap();
    let address = memory::regions::commit(layout.size(), "test texture").expect("video memory");
    let mut out = std::ptr::null_mut();
    assert_eq!(resources::placed(address, &desc, D3D12_BARRIER_LAYOUT_COMMON, std::ptr::null(), &mut out), 0);
    // The game's texels, written in the console layout (linear: rows of the layout's pitch).
    let texels: Vec<u32> = (0..w * h).map(|k| 0xFF00_0000 | k).collect();
    // Laid out by reading back what `read` gives for a buffer we fill: write through the layout's own rows.
    let row = layout.size() / h as u64;
    for y in 0..h as u64 {
        for x in 0..w as u64 {
            unsafe { *((address + y * row + 4 * x) as *mut u32) = texels[(y * w as u64 + x) as usize] };
        }
    }
    graphics::uploads::written(address, layout.size());
    let r = resources::of(out).unwrap();
    let texture = r.texture().unwrap().clone();
    let d = &base::gpu::gpu().unwrap().device;
    unsafe {
        let upload_queue: ID3D12CommandQueue = d.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() }).unwrap();
        let uploads = graphics::uploads::flush(D3D12_COMMAND_LIST_TYPE_DIRECT).expect("the texture pending");
        upload_queue.ExecuteCommandLists(&[Some(uploads)]);
        graphics::uploads::ran(&upload_queue, D3D12_COMMAND_LIST_TYPE_DIRECT);
        let f: ID3D12Fence = d.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        upload_queue.Signal(&f, 1).unwrap();
        let e = CreateEventW(None, false, false, None).unwrap();
        f.SetEventOnCompletion(1, e).unwrap();
        WaitForSingleObject(e, INFINITE);
        let props = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
        let mut bd = memory::regions::buffer_desc(256 * h as u64);
        bd.Flags = D3D12_RESOURCE_FLAG_NONE;
        let mut back: Option<ID3D12Resource> = None;
        d.CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &bd, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut back).unwrap();
        let back = back.unwrap();
        let queue: ID3D12CommandQueue = d.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() }).unwrap();
        let allocator: ID3D12CommandAllocator = d.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
        let list: ID3D12GraphicsCommandList = d.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).unwrap();
        let footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT { Offset: 0, Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: DXGI_FORMAT_R8G8B8A8_UNORM, Width: w, Height: h, Depth: 1, RowPitch: 256 } };
        let dst = D3D12_TEXTURE_COPY_LOCATION { pResource: std::mem::ManuallyDrop::new(Some(back.clone())), Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT, Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: footprint } };
        let src = D3D12_TEXTURE_COPY_LOCATION { pResource: std::mem::ManuallyDrop::new(Some(texture)), Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX, Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 } };
        list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
        list.Close().unwrap();
        queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
        let fence: ID3D12Fence = d.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        queue.Signal(&fence, 1).unwrap();
        let event = CreateEventW(None, false, false, None).unwrap();
        fence.SetEventOnCompletion(1, event).unwrap();
        WaitForSingleObject(event, INFINITE);
        let mut p = std::ptr::null_mut();
        back.Map(0, None, Some(&mut p)).unwrap();
        for y in 0..h as usize {
            let got = std::slice::from_raw_parts((p as *const u8).add(256 * y) as *const u32, w as usize);
            assert_eq!(got, &texels[y * w as usize..(y + 1) * w as usize], "row {y}");
        }
    }
}
