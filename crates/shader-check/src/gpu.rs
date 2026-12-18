//! Runs one compiled compute program on the PC GPU against the runtime interface: root constants in b0, console
//! memory as raw views in the resource heap, one workgroup dispatched alone.

use std::mem::ManuallyDrop;

use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D::{D3D_FEATURE_LEVEL_12_0, ID3DBlob};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R32_TYPELESS, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::{Interface, Result};

use shader_compiler::emit::abi;

pub struct Gpu {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    fence: ID3D12Fence,
    event: HANDLE,
    next: u64,
    root: ID3D12RootSignature,
    heap: ID3D12DescriptorHeap,
    memory: ID3D12Resource,
    upload: ID3D12Resource,
    readback: ID3D12Resource,
    bytes: u64,
    /// Wave64 halves' exchange records (see `emit::exchange`), at heap index `windows`.
    _exchange: ID3D12Resource,
    windows: u32,
    epoch: u32,
}

const RECORDS: u32 = 64;
/// Heap index of texture slot 0.
pub const TEXTURES: u32 = 8;

pub enum Ran {
    /// Memory after, and each texture job's contents after (for the ones written).
    Memory(Vec<u32>, Vec<Option<Vec<u32>>>),
    /// The pipeline could not be built: the driver's message.
    Rejected(String),
    /// The dispatch did not finish in time, or the device was lost.
    Hung(String),
}

fn buffer(device: &ID3D12Device, heap: D3D12_HEAP_TYPE, bytes: u64, flags: D3D12_RESOURCE_FLAGS, state: D3D12_RESOURCE_STATES) -> Result<ID3D12Resource> {
    let props = D3D12_HEAP_PROPERTIES { Type: heap, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: flags,
        ..Default::default()
    };
    let mut r: Option<ID3D12Resource> = None;
    unsafe { device.CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut r)? };
    Ok(r.unwrap())
}

fn transition(resource: &ID3D12Resource, before: D3D12_RESOURCE_STATES, after: D3D12_RESOURCE_STATES) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: unsafe { std::mem::transmute_copy(resource) },
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    }
}

impl Gpu {
    /// `windows` views of `window_bytes` each, at heap indices 0 onward.
    pub fn new(windows: u32, window_bytes: u32, slots: u32) -> Result<Self> {
        let mut device: Option<ID3D12Device> = None;
        unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut device)? };
        let device = device.unwrap();
        let mut model = D3D12_FEATURE_DATA_SHADER_MODEL { HighestShaderModel: D3D_SHADER_MODEL_6_6 };
        unsafe { device.CheckFeatureSupport(D3D12_FEATURE_SHADER_MODEL, &mut model as *mut _ as *mut _, size_of::<D3D12_FEATURE_DATA_SHADER_MODEL>() as u32)? };
        if model.HighestShaderModel.0 < D3D_SHADER_MODEL_6_6.0 {
            return Err(windows::core::Error::new(windows::core::HRESULT(-1), "no shader model 6.6"));
        }
        let queue: ID3D12CommandQueue = unsafe { device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() })? };
        let allocator: ID3D12CommandAllocator = unsafe { device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)? };
        let list: ID3D12GraphicsCommandList = unsafe { device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)? };
        unsafe { list.Close()? };
        let fence: ID3D12Fence = unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE)? };
        let event = unsafe { CreateEventW(None, false, false, None)? };

        let param = D3D12_ROOT_PARAMETER1 {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
            Anonymous: D3D12_ROOT_PARAMETER1_0 { Constants: D3D12_ROOT_CONSTANTS { ShaderRegister: 0, RegisterSpace: 0, Num32BitValues: abi::ROOT_DWORDS } },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        };
        let desc = D3D12_VERSIONED_ROOT_SIGNATURE_DESC {
            Version: D3D_ROOT_SIGNATURE_VERSION_1_1,
            Anonymous: D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0 {
                Desc_1_1: D3D12_ROOT_SIGNATURE_DESC1 {
                    NumParameters: 1,
                    pParameters: &param,
                    Flags: D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED | D3D12_ROOT_SIGNATURE_FLAG_SAMPLER_HEAP_DIRECTLY_INDEXED,
                    ..Default::default()
                },
            },
        };
        let mut blob: Option<ID3DBlob> = None;
        unsafe { D3D12SerializeVersionedRootSignature(&desc, &mut blob, None)? };
        let blob = blob.unwrap();
        let bytes = unsafe { std::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize()) };
        let root: ID3D12RootSignature = unsafe { device.CreateRootSignature(0, bytes)? };

        let total = windows as u64 * window_bytes as u64;
        let memory = buffer(&device, D3D12_HEAP_TYPE_DEFAULT, total, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_DEST)?;
        let upload = buffer(&device, D3D12_HEAP_TYPE_UPLOAD, total, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ)?;
        let readback = buffer(&device, D3D12_HEAP_TYPE_READBACK, total, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST)?;
        let heap: ID3D12DescriptorHeap = unsafe {
            device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: TEXTURES + slots,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })?
        };
        let step = unsafe { device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) } as usize;
        let start = unsafe { heap.GetCPUDescriptorHandleForHeapStart() };
        let dwords = window_bytes as u64 / 4;
        for w in 0..windows as u64 {
            let view = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: DXGI_FORMAT_R32_TYPELESS,
                ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
                Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Buffer: D3D12_BUFFER_UAV { FirstElement: w * dwords, NumElements: dwords as u32, StructureByteStride: 0, CounterOffsetInBytes: 0, Flags: D3D12_BUFFER_UAV_FLAG_RAW },
                },
            };
            let at = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start.ptr + w as usize * step };
            unsafe { device.CreateUnorderedAccessView(&memory, None, Some(&view), at) };
        }
        let exchange = buffer(&device, D3D12_HEAP_TYPE_DEFAULT, (RECORDS * shader_compiler::emit::EXCHANGE_RECORD) as u64, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)?;
        let view = D3D12_UNORDERED_ACCESS_VIEW_DESC {
            Format: DXGI_FORMAT_R32_TYPELESS,
            ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
            Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                Buffer: D3D12_BUFFER_UAV { FirstElement: 0, NumElements: RECORDS * shader_compiler::emit::EXCHANGE_RECORD / 4, StructureByteStride: 0, CounterOffsetInBytes: 0, Flags: D3D12_BUFFER_UAV_FLAG_RAW },
            },
        };
        let at = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start.ptr + windows as usize * step };
        unsafe { device.CreateUnorderedAccessView(&exchange, None, Some(&view), at) };
        for slot in 0..slots {
            crate::textures::null(&device, D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start.ptr + (TEXTURES + slot) as usize * step });
        }
        Ok(Self { device, queue, allocator, list, fence, event, next: 0, root, heap, memory, upload, readback, bytes: total, _exchange: exchange, windows, epoch: 0 })
    }

    pub fn alive(&self) -> bool {
        unsafe { self.device.GetDeviceRemovedReason() }.is_ok()
    }

    /// Runs `dxil` once with memory starting as `initial` and the given root constants; returns memory after.
    pub fn run(&mut self, dxil: &[u8], initial: &[u32], root: &[u32; abi::ROOT_DWORDS as usize], jobs: &[crate::textures::Job], timeout_ms: u32) -> Result<Ran> {
        self.dispatch(dxil, false, initial, root, jobs, timeout_ms)
    }

    /// As `run`, for a mesh program: one group through a pipeline with no pixel stage.
    pub fn run_mesh(&mut self, dxil: &[u8], initial: &[u32], root: &[u32; abi::ROOT_DWORDS as usize], timeout_ms: u32) -> Result<Ran> {
        self.dispatch(dxil, true, initial, root, &[], timeout_ms)
    }

    fn mesh_pipeline(&self, dxil: &[u8]) -> Result<ID3D12PipelineState> {
        #[repr(C, align(8))]
        struct Sub<T> {
            ty: D3D12_PIPELINE_STATE_SUBOBJECT_TYPE,
            value: T,
        }
        #[repr(C)]
        struct Stream {
            root: Sub<*mut std::ffi::c_void>,
            ms: Sub<D3D12_SHADER_BYTECODE>,
            raster: Sub<D3D12_RASTERIZER_DESC>,
            depth: Sub<D3D12_DEPTH_STENCIL_DESC>,
            targets: Sub<D3D12_RT_FORMAT_ARRAY>,
            samples: Sub<DXGI_SAMPLE_DESC>,
            mask: Sub<u32>,
        }
        let mut stream = Stream {
            root: Sub { ty: D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE, value: self.root.as_raw() },
            ms: Sub { ty: D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS, value: D3D12_SHADER_BYTECODE { pShaderBytecode: dxil.as_ptr() as *const _, BytecodeLength: dxil.len() } },
            raster: Sub {
                ty: D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER,
                value: D3D12_RASTERIZER_DESC { FillMode: D3D12_FILL_MODE_SOLID, CullMode: D3D12_CULL_MODE_NONE, DepthClipEnable: true.into(), ..Default::default() },
            },
            depth: Sub { ty: D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL, value: D3D12_DEPTH_STENCIL_DESC::default() },
            targets: Sub { ty: D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RENDER_TARGET_FORMATS, value: D3D12_RT_FORMAT_ARRAY::default() },
            samples: Sub { ty: D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_DESC, value: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 } },
            mask: Sub { ty: D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_MASK, value: u32::MAX },
        };
        let desc = D3D12_PIPELINE_STATE_STREAM_DESC { SizeInBytes: size_of::<Stream>(), pPipelineStateSubobjectStream: &mut stream as *mut _ as *mut _ };
        let device: ID3D12Device2 = self.device.cast()?;
        unsafe { device.CreatePipelineState(&desc) }
    }

    fn dispatch(&mut self, dxil: &[u8], mesh: bool, initial: &[u32], root: &[u32; abi::ROOT_DWORDS as usize], jobs: &[crate::textures::Job], timeout_ms: u32) -> Result<Ran> {
        let mut root = *root;
        root[abi::RESOURCE_INDEX as usize] = TEXTURES;
        root[abi::UAV_INDEX as usize] = TEXTURES;
        root[abi::RESOURCE_COUNT as usize] = u32::MAX;
        root[abi::SAMPLER_COUNT as usize] = u32::MAX;
        self.epoch = self.epoch.wrapping_add(1);
        root[abi::EXCHANGE as usize] = self.windows;
        root[abi::EPOCH as usize] = self.epoch;
        root[abi::GROUPS_X as usize] = 1;
        root[abi::GROUPS_Y as usize] = 1;
        root[abi::EXCHANGE_MASK as usize] = RECORDS - 1;
        let made: Result<ID3D12PipelineState> = if mesh {
            self.mesh_pipeline(dxil)
        } else {
            let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: ManuallyDrop::new(Some(self.root.clone())),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: dxil.as_ptr() as *const _, BytecodeLength: dxil.len() },
                ..Default::default()
            };
            let made = unsafe { self.device.CreateComputePipelineState(&desc) };
            drop(ManuallyDrop::into_inner(desc.pRootSignature));
            made
        };
        let pipeline = match made {
            Ok(p) => p,
            Err(e) => return Ok(Ran::Rejected(e.message())),
        };
        unsafe {
            let mut at = std::ptr::null_mut();
            self.upload.Map(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }), Some(&mut at))?;
            std::ptr::copy_nonoverlapping(initial.as_ptr(), at as *mut u32, initial.len().min(self.bytes as usize / 4));
            self.upload.Unmap(0, None);

            self.allocator.Reset()?;
            self.list.Reset(&self.allocator, &pipeline)?;
            self.list.CopyBufferRegion(&self.memory, 0, &self.upload, 0, self.bytes);
            let step = self.device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) as usize;
            let start = self.heap.GetCPUDescriptorHandleForHeapStart();
            let view = |slot: u32| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: start.ptr + (TEXTURES + slot) as usize * step };
            let mut made = Vec::with_capacity(jobs.len());
            for job in jobs {
                made.push(crate::textures::make(&self.device, &self.list, job, view(job.slot))?);
            }
            self.list.ResourceBarrier(&[transition(&self.memory, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)]);
            self.list.SetDescriptorHeaps(&[Some(self.heap.clone())]);
            if mesh {
                self.list.SetGraphicsRootSignature(&self.root);
                self.list.SetGraphicsRoot32BitConstants(0, abi::ROOT_DWORDS, root.as_ptr() as *const _, 0);
                let viewport = D3D12_VIEWPORT { Width: 64.0, Height: 64.0, MaxDepth: 1.0, ..Default::default() };
                self.list.RSSetViewports(&[viewport]);
                self.list.RSSetScissorRects(&[windows::Win32::Foundation::RECT { left: 0, top: 0, right: 64, bottom: 64 }]);
                self.list.cast::<ID3D12GraphicsCommandList6>()?.DispatchMesh(1, 1, 1);
            } else {
                self.list.SetComputeRootSignature(&self.root);
                self.list.SetComputeRoot32BitConstants(0, abi::ROOT_DWORDS, root.as_ptr() as *const _, 0);
                self.list.Dispatch(1, 1, 1);
            }
            self.list.ResourceBarrier(&[transition(&self.memory, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            self.list.CopyBufferRegion(&self.readback, 0, &self.memory, 0, self.bytes);
            made.iter().for_each(|m| crate::textures::copy_back(&self.list, m));
            self.list.ResourceBarrier(&[transition(&self.memory, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COPY_DEST)]);
            self.list.Close()?;
            self.queue.ExecuteCommandLists(&[Some(self.list.cast()?)]);
            self.next += 1;
            self.queue.Signal(&self.fence, self.next)?;
            if self.fence.GetCompletedValue() < self.next {
                self.fence.SetEventOnCompletion(self.next, self.event)?;
                if WaitForSingleObject(self.event, timeout_ms) != WAIT_OBJECT_0 {
                    return Ok(Ran::Hung(format!("no finish within {timeout_ms} ms")));
                }
            }
            if let Err(e) = self.device.GetDeviceRemovedReason() {
                return Ok(Ran::Hung(e.message()));
            }
            let mut written = Vec::with_capacity(made.len());
            for m in &made {
                written.push(crate::textures::read(m)?);
            }
            for job in jobs {
                crate::textures::null(&self.device, view(job.slot));
            }
            let mut at = std::ptr::null_mut();
            self.readback.Map(0, Some(&D3D12_RANGE { Begin: 0, End: self.bytes as usize }), Some(&mut at))?;
            let out = std::slice::from_raw_parts(at as *const u32, self.bytes as usize / 4).to_vec();
            self.readback.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
            Ok(Ran::Memory(out, written))
        }
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.event);
        }
    }
}
