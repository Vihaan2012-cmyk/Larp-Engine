//! Which memory the GPU can see through a 4 GiB reserved buffer (the shaders' memory windows): heap tiles of a
//! CPU-visible heap mapped into it, CPU writes through the heap's own mapping, GPU copies out of the window.

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_1;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Threading::*;
use windows::core::*;

const TILE: u64 = 64 << 10;
const WINDOW: u64 = 4 << 30;
const SIZE: u64 = 64 << 20;

fn buffer_desc(size: u64, flags: D3D12_RESOURCE_FLAGS) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: size,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: flags,
        ..Default::default()
    }
}

struct Gpu {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    fence: ID3D12Fence,
    value: u64,
    info: Option<ID3D12InfoQueue>,
}

impl Gpu {
    fn wait(&mut self) {
        self.value += 1;
        unsafe {
            self.queue.Signal(&self.fence, self.value).unwrap();
            let event = CreateEventW(None, false, false, None).unwrap();
            self.fence.SetEventOnCompletion(self.value, event).unwrap();
            WaitForSingleObject(event, INFINITE);
            let _ = CloseHandle(event);
        }
    }

    fn messages(&self, what: &str) {
        let Some(q) = &self.info else { return };
        unsafe {
            for k in 0..q.GetNumStoredMessages() {
                let mut size = 0;
                let _ = q.GetMessage(k, None, &mut size);
                let mut bytes = vec![0u8; size];
                let m = bytes.as_mut_ptr() as *mut D3D12_MESSAGE;
                if q.GetMessage(k, Some(m), &mut size).is_ok() {
                    println!("  [{what}] {}", std::ffi::CStr::from_ptr((*m).pDescription as *const i8).to_string_lossy());
                }
            }
            q.ClearStoredMessages();
        }
    }

    /// Maps window tiles at `offset` to `heap` tiles 0.., writes a pattern through `cpu`, copies it out of the
    /// window on the GPU, and checks it.
    fn check(&mut self, name: &str, heap: &ID3D12Heap, cpu: *mut u8, offset: u64) {
        unsafe {
            let mut window: Option<ID3D12Resource> = None;
            if let Err(e) = self.device.CreateReservedResource(&buffer_desc(WINDOW, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS), D3D12_RESOURCE_STATE_COMMON, None, &mut window) {
                println!("{name}: reserved 4 GiB buffer failed: {e}");
                return;
            }
            let window = window.unwrap();
            let tiles = (SIZE / TILE) as u32;
            let start = D3D12_TILED_RESOURCE_COORDINATE { X: (offset / TILE) as u32, ..Default::default() };
            let region = D3D12_TILE_REGION_SIZE { NumTiles: tiles, UseBox: false.into(), ..Default::default() };
            let flags = D3D12_TILE_RANGE_FLAG_NONE;
            let heap_start = 0u32;
            self.queue.UpdateTileMappings(&window, 1, Some(&start), Some(&region), heap, 1, Some(&flags), Some(&heap_start), Some(&tiles), D3D12_TILE_MAPPING_FLAG_NONE);
            self.wait();
            self.messages(name);
            for k in 0..SIZE as usize / 4 {
                *(cpu as *mut u32).add(k) = k as u32 ^ 0x5A5A_0000;
            }
            let readback_props = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
            let mut out: Option<ID3D12Resource> = None;
            self.device.CreateCommittedResource(&readback_props, D3D12_HEAP_FLAG_NONE, &buffer_desc(SIZE, D3D12_RESOURCE_FLAG_NONE), D3D12_RESOURCE_STATE_COPY_DEST, None, &mut out).unwrap();
            let out = out.unwrap();
            let allocator: ID3D12CommandAllocator = self.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
            let list: ID3D12GraphicsCommandList = self.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).unwrap();
            list.CopyBufferRegion(&out, 0, &window, offset, SIZE);
            list.Close().unwrap();
            self.queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
            self.wait();
            self.messages(name);
            let mut p = std::ptr::null_mut();
            out.Map(0, None, Some(&mut p)).unwrap();
            let got = std::slice::from_raw_parts(p as *const u32, SIZE as usize / 4);
            let bad = got.iter().enumerate().filter(|&(k, &v)| v != k as u32 ^ 0x5A5A_0000).count();
            println!("{name}: cpu {cpu:?}, window offset {offset:#x}: {} words, {bad} wrong (first {:#x})", got.len(), got[0]);
        }
    }
}

fn main() -> Result<()> {
    unsafe {
        let mut debug: Option<ID3D12Debug> = None;
        let layer = std::env::var("DEBUG").is_ok() && D3D12GetDebugInterface(&mut debug).is_ok();
        if let Some(d) = &debug {
            d.EnableDebugLayer();
        }
        println!("debug layer: {layer}");
        let factory: IDXGIFactory4 = CreateDXGIFactory1()?;
        let (adapter, desc) = (0..)
            .map_while(|i| factory.EnumAdapters1(i).ok())
            .filter_map(|a| a.GetDesc1().ok().map(|d| (a, d)))
            .filter(|(_, d)| d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0)
            .max_by_key(|(_, d)| d.DedicatedVideoMemory)
            .unwrap();
        println!("adapter: {}", String::from_utf16_lossy(&desc.Description).trim_end_matches('\0'));
        let mut device: Option<ID3D12Device> = None;
        D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_1, &mut device)?;
        let device = device.unwrap();

        let mut o = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
        device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS, &mut o as *mut _ as *mut _, size_of_val(&o) as u32)?;
        println!("tiled tier {}, resource heap tier {}, binding tier {}", o.TiledResourcesTier.0, o.ResourceHeapTier.0, o.ResourceBindingTier.0);
        let mut va = D3D12_FEATURE_DATA_GPU_VIRTUAL_ADDRESS_SUPPORT::default();
        device.CheckFeatureSupport(D3D12_FEATURE_GPU_VIRTUAL_ADDRESS_SUPPORT, &mut va as *mut _ as *mut _, size_of_val(&va) as u32)?;
        println!("va bits per resource {}, per process {}", va.MaxGPUVirtualAddressBitsPerResource, va.MaxGPUVirtualAddressBitsPerProcess);
        let mut o16 = D3D12_FEATURE_DATA_D3D12_OPTIONS16::default();
        let r = device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS16, &mut o16 as *mut _ as *mut _, size_of_val(&o16) as u32);
        println!("gpu upload heaps: {:?} {}", r.is_ok(), o16.GPUUploadHeapSupported.as_bool());
        let mut o19 = D3D12_FEATURE_DATA_D3D12_OPTIONS19::default();
        let r = device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS19, &mut o19 as *mut _ as *mut _, size_of_val(&o19) as u32);
        println!("view heap max {} sampler heap max {} ({:?})", o19.MaxViewDescriptorHeapSize, o19.MaxSamplerDescriptorHeapSize, r.is_ok());
        for n in [1_000_000u32, 2_000_000, 4_000_000, 8_000_000] {
            let h: Result<ID3D12DescriptorHeap> = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, NumDescriptors: n, Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE, NodeMask: 0 });
            println!("shader-visible view heap of {n}: {:?}", h.map(|_| ()).map_err(|e| e.code()));
        }

        let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() })?;
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
        let info = device.cast::<ID3D12InfoQueue>().ok();
        let mut gpu = Gpu { device: device.clone(), queue, fence, value: 0, info };
        let offset = 0x1234_0000u64;

        let heaps = [
            ("gpu upload", D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_GPU_UPLOAD, ..Default::default() }),
            ("upload", D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() }),
            ("custom write-back L0", D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_CUSTOM, CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK, MemoryPoolPreference: D3D12_MEMORY_POOL_L0, ..Default::default() }),
            ("custom write-combine L0", D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_CUSTOM, CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_COMBINE, MemoryPoolPreference: D3D12_MEMORY_POOL_L0, ..Default::default() }),
        ];
        for (name, props) in heaps {
            let desc = D3D12_HEAP_DESC { SizeInBytes: SIZE, Properties: props, Alignment: TILE, Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS };
            let mut heap: Option<ID3D12Heap> = None;
            if let Err(e) = device.CreateHeap(&desc, &mut heap) {
                println!("{name}: heap failed: {e}");
                gpu.messages(name);
                continue;
            }
            let heap = heap.unwrap();
            let mut placed: Option<ID3D12Resource> = None;
            let state = if props.Type == D3D12_HEAP_TYPE_UPLOAD { D3D12_RESOURCE_STATE_GENERIC_READ } else { D3D12_RESOURCE_STATE_COMMON };
            let flags = if props.Type == D3D12_HEAP_TYPE_UPLOAD { D3D12_RESOURCE_FLAG_NONE } else { D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS };
            if let Err(e) = device.CreatePlacedResource(&heap, 0, &buffer_desc(SIZE, flags), state, None, &mut placed) {
                println!("{name}: placed buffer failed: {e}");
                continue;
            }
            let placed = placed.unwrap();
            let mut p = std::ptr::null_mut();
            placed.Map(0, None, Some(&mut p))?;
            println!("{name}: mapped at {p:?} (64 KiB aligned: {})", p as usize % TILE as usize == 0);
            gpu.check(name, &heap, p as *mut u8, offset);
        }

        let d3: ID3D12Device3 = device.cast()?;
        let cpu = VirtualAlloc(None, SIZE as usize, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) as *mut u8;
        match d3.OpenExistingHeapFromAddress::<ID3D12Heap>(cpu as *const _) {
            Ok(heap) => {
                println!("existing address: heap size {:#x}", heap.GetDesc().SizeInBytes);
                gpu.check("existing address", &heap, cpu, offset);
            }
            Err(e) => println!("existing address: failed: {e}"),
        }
    }
    Ok(())
}
