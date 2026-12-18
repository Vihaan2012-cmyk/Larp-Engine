//! The device: `D3D12XboxCreateDevice` hands the game a console device object over the PC device (`base::gpu`).
//! Its out-of-line flag is set, so the calls the console header would inline (descriptor writes among them)
//! come through the table too. Each method passes to the module that owns what it makes.

use std::ffi::c_void;

use windows::Win32::Graphics::Direct3D12::*;

use base::{gpu::gpu, guard, log};

use crate::object::{self, Kind, Object, E_FAIL, E_INVALIDARG, E_NOTIMPL};
use crate::{allocator, descriptors, fence, list, pipelines, queue, resources, stream, tables};

pub const KIND: Kind = Kind { interface: "ID3D12Device11", table: "D3D12Device11", slots: tables::D3D12_DEVICE11 };

/// The console's device fields (`m_NullConstantBufferAddress`, the out-of-line flags in 64 bytes of room).
#[repr(C)]
pub struct Device {
    null_constant_buffer: u64,
    out_of_line: [u32; 16],
}

const OUT_OF_LINE_COMMON: u32 = 1;

/// The device answers for its own interfaces, and for `IDXGIDevice` with the console's DXGI device.
extern "system" fn query_interface(this: *mut Object<Device>, iid: *const [u8; 16], out: *mut *mut c_void) -> i32 {
    guard("ID3D12Device::QueryInterface", object::E_NOINTERFACE, || {
        // SAFETY: the caller's IID and out pointer.
        let (Some(iid), false) = (unsafe { iid.as_ref() }, out.is_null()) else { return object::E_POINTER };
        let answer = if object::answers(KIND.interface, iid) {
            this as *mut c_void
        } else if object::answers(crate::dxgi::DEVICE.interface, iid) {
            crate::dxgi::device(this as *mut c_void)
        } else {
            log::line(&format!("graphics: the device was asked for interface {}: no", log::guid(iid)));
            // SAFETY: as above.
            unsafe { *out = std::ptr::null_mut() };
            return object::E_NOINTERFACE;
        };
        object::retain(answer);
        // SAFETY: as above.
        unsafe { *out = answer };
        0
    })
}

extern "system" fn get_node_count(_this: *mut Object<Device>) -> u32 {
    1
}

extern "system" fn get_descriptor_handle_increment_size(_this: *mut Object<Device>, kind: D3D12_DESCRIPTOR_HEAP_TYPE) -> u32 {
    descriptors::SIZES.get(kind.0 as usize).copied().unwrap_or(32)
}

extern "system" fn create_command_queue(_this: *mut Object<Device>, desc: *const D3D12_COMMAND_QUEUE_DESC, _iid: *const c_void, out: *mut *mut c_void) -> i32 {
    guard("CreateCommandQueue", E_FAIL, || queue::create(desc, out))
}

extern "system" fn create_command_queue_x(_this: *mut Object<Device>, desc: *const queue::QueueX, _iid: *const c_void, out: *mut *mut c_void) -> i32 {
    guard("CreateCommandQueueX", E_FAIL, || queue::create_x(desc, out))
}

extern "system" fn create_command_allocator(_this: *mut Object<Device>, kind: D3D12_COMMAND_LIST_TYPE, _iid: *const c_void, out: *mut *mut c_void) -> i32 {
    guard("CreateCommandAllocator", E_FAIL, || allocator::create(kind, out))
}

extern "system" fn create_command_list(_this: *mut Object<Device>, _node: u32, kind: D3D12_COMMAND_LIST_TYPE, allocator: *mut c_void, pipeline: *mut c_void, _iid: *const c_void, out: *mut *mut c_void) -> i32 {
    guard("CreateCommandList", E_FAIL, || list::create(kind, allocator, pipeline, out))
}

extern "system" fn create_command_list_x(_this: *mut Object<Device>, desc: *const list::ListX, allocator: *mut c_void, pipeline: *mut c_void, _iid: *const c_void, out: *mut *mut c_void) -> i32 {
    guard("CreateCommandListX", E_FAIL, || list::create_x(desc, allocator, pipeline, out))
}

extern "system" fn create_fence(_this: *mut Object<Device>, initial: u64, flags: D3D12_FENCE_FLAGS, _iid: *const c_void, out: *mut *mut c_void) -> i32 {
    guard("CreateFence", E_FAIL, || fence::create(initial, flags, out))
}

extern "system" fn get_custom_heap_properties(out: *mut D3D12_HEAP_PROPERTIES, _this: *mut Object<Device>, node: u32, kind: D3D12_HEAP_TYPE) -> *mut D3D12_HEAP_PROPERTIES {
    guard("GetCustomHeapProperties", out, || {
        // SAFETY: the caller's result.
        if let (Some(g), Some(o)) = (gpu(), unsafe { out.as_mut() }) {
            // SAFETY: a plain query.
            *o = unsafe { g.device.GetCustomHeapProperties(node, kind) };
        }
        out
    })
}

extern "system" fn create_descriptor_heap(_this: *mut Object<Device>, desc: *const D3D12_DESCRIPTOR_HEAP_DESC, _iid: *const c_void, out: *mut *mut c_void) -> i32 {
    guard("CreateDescriptorHeap", E_FAIL, || descriptors::create(desc, out))
}

extern "system" fn create_root_signature(_this: *mut Object<Device>, _node: u32, blob: *const c_void, size: usize, _iid: *const c_void, out: *mut *mut c_void) -> i32 {
    guard("CreateRootSignature", E_FAIL, || pipelines::create_root(blob as *const u8, size, out))
}

extern "system" fn create_constant_buffer_view(_this: *mut Object<Device>, desc: *const D3D12_CONSTANT_BUFFER_VIEW_DESC, handle: u64) {
    guard("CreateConstantBufferView", (), || descriptors::constant_buffer(desc, handle))
}

extern "system" fn create_shader_resource_view(_this: *mut Object<Device>, resource: *mut c_void, desc: *const D3D12_SHADER_RESOURCE_VIEW_DESC, handle: u64) {
    guard("CreateShaderResourceView", (), || descriptors::shader_resource(resource, desc, handle))
}

extern "system" fn create_unordered_access_view(_this: *mut Object<Device>, resource: *mut c_void, _counter: *mut c_void, desc: *const D3D12_UNORDERED_ACCESS_VIEW_DESC, handle: u64) {
    guard("CreateUnorderedAccessView", (), || descriptors::unordered_access(resource, desc, handle))
}

/// `D3D12XBOX_SHADER_RESOURCE_VIEW_DESC`: the PC description, then where the memory is.
#[repr(C)]
struct PlacedSrv {
    view: D3D12_SHADER_RESOURCE_VIEW_DESC,
    location: u64,
    image_format: u32,
    memory_type: u32,
    warn_lod: f32,
    perf: i32,
}

/// `D3D12XBOX_UNORDERED_ACCESS_VIEW_DESC`.
#[repr(C)]
struct PlacedUav {
    view: D3D12_UNORDERED_ACCESS_VIEW_DESC,
    location: u64,
    counter: u64,
    memory_type: u32,
}

extern "system" fn create_placed_raw_srv(_this: *mut Object<Device>, d: *const D3D12_RESOURCE_DESC, desc: *const PlacedSrv, handle: u64) {
    guard("CreatePlacedRawShaderResourceViewX", (), || {
        // SAFETY: the game's descriptions.
        let (Some(d), Some(v)) = (unsafe { d.as_ref() }, unsafe { desc.as_ref() }) else { return };
        descriptors::placed_shader_resource(d, v.location, Some(&v.view), handle)
    })
}

extern "system" fn create_placed_raw_uav(_this: *mut Object<Device>, d: *const D3D12_RESOURCE_DESC, desc: *const PlacedUav, handle: u64) {
    guard("CreatePlacedRawUnorderedAccessViewX", (), || {
        // SAFETY: the game's descriptions.
        let (Some(d), Some(v)) = (unsafe { d.as_ref() }, unsafe { desc.as_ref() }) else { return };
        descriptors::placed_unordered_access(d, v.location, Some(&v.view), handle)
    })
}

extern "system" fn create_placed_srv(_this: *mut Object<Device>, resource: *mut c_void, desc: *const PlacedSrv, handle: u64) {
    guard("CreatePlacedShaderResourceViewX", (), || {
        // SAFETY: the game's description.
        let Some(v) = (unsafe { desc.as_ref() }) else { return };
        let Some(r) = crate::resources::of(resource) else { return };
        let d = crate::resources::desc_of(r);
        descriptors::placed_shader_resource(&d, if v.location != 0 { v.location } else { r.address }, Some(&v.view), handle)
    })
}

extern "system" fn create_placed_uav(_this: *mut Object<Device>, resource: *mut c_void, desc: *const PlacedUav, handle: u64) {
    guard("CreatePlacedUnorderedAccessViewX", (), || {
        // SAFETY: the game's description.
        let Some(v) = (unsafe { desc.as_ref() }) else { return };
        let Some(r) = crate::resources::of(resource) else { return };
        let d = crate::resources::desc_of(r);
        descriptors::placed_unordered_access(&d, if v.location != 0 { v.location } else { r.address }, Some(&v.view), handle)
    })
}

/// Page pools the game registered (for page-mapping copies on queues): address and page count.
static PAGE_POOLS: base::sync::Lock<Vec<(u64, u32)>> = base::sync::Lock::new(Vec::new());

extern "system" fn register_page_pool(_this: *mut Object<Device>, address: u64, pages: u32, out: *mut usize) -> i32 {
    guard("RegisterPagePoolX", E_FAIL, || {
        if out.is_null() {
            return object::E_INVALIDARG;
        }
        let mut pools = PAGE_POOLS.lock();
        pools.push((address, pages));
        log::line(&format!("graphics: page pool of {pages} pages at {address:#x}"));
        // SAFETY: the caller's out pointer; the handle is the pool's number, from 1.
        unsafe { *out = pools.len() };
        0
    })
}

extern "system" fn unregister_page_pool(_this: *mut Object<Device>, handle: usize) -> i32 {
    guard("UnregisterPagePoolX", E_FAIL, || {
        if let Some(p) = PAGE_POOLS.lock().get_mut(handle.wrapping_sub(1)) {
            *p = (0, 0);
        }
        0
    })
}

extern "system" fn create_render_target_view(_this: *mut Object<Device>, resource: *mut c_void, desc: *const D3D12_RENDER_TARGET_VIEW_DESC, handle: u64) {
    guard("CreateRenderTargetView", (), || descriptors::render_target(resource, desc, handle))
}

extern "system" fn create_depth_stencil_view(_this: *mut Object<Device>, resource: *mut c_void, desc: *const D3D12_DEPTH_STENCIL_VIEW_DESC, handle: u64) {
    guard("CreateDepthStencilView", (), || descriptors::depth_stencil(resource, desc, handle))
}

extern "system" fn create_sampler(_this: *mut Object<Device>, desc: *const D3D12_SAMPLER_DESC, handle: u64) {
    guard("CreateSampler", (), || {
        // SAFETY: the game's description.
        if let Some(d) = unsafe { desc.as_ref() } {
            descriptors::sampler(d, handle);
        }
    })
}

extern "system" fn create_sampler_x(_this: *mut Object<Device>, desc: *const descriptors::SamplerX, handle: u64) {
    guard("CreateSamplerX", (), || descriptors::sampler_x(desc, handle))
}

extern "system" fn create_command_signature(_this: *mut Object<Device>, desc: *const D3D12_COMMAND_SIGNATURE_DESC, _root: *mut c_void, _iid: *const c_void, out: *mut *mut c_void) -> i32 {
    guard("CreateCommandSignature", E_FAIL, || crate::indirect::create(desc, out))
}

extern "system" fn create_query_heap(_this: *mut Object<Device>, desc: *const D3D12_QUERY_HEAP_DESC, _iid: *const c_void, out: *mut *mut c_void) -> i32 {
    guard("CreateQueryHeap", E_FAIL, || crate::queries::create(desc, out))
}

extern "system" fn copy_descriptors_simple(_this: *mut Object<Device>, count: u32, dst: u64, src: u64, kind: D3D12_DESCRIPTOR_HEAP_TYPE) {
    guard("CopyDescriptorsSimple", (), || descriptors::copy(count, dst, src, kind))
}

extern "system" fn copy_descriptors(_this: *mut Object<Device>, dst_ranges: u32, dst_starts: *const u64, dst_sizes: *const u32, src_ranges: u32, src_starts: *const u64, src_sizes: *const u32, kind: D3D12_DESCRIPTOR_HEAP_TYPE) {
    guard("CopyDescriptors", (), || {
        if dst_starts.is_null() || src_starts.is_null() || dst_ranges > 1 << 16 || src_ranges > 1 << 16 {
            return;
        }
        // SAFETY: the game's range arrays (sizes absent: one descriptor each).
        let (ds, ss) = unsafe { (std::slice::from_raw_parts(dst_starts, dst_ranges as usize), std::slice::from_raw_parts(src_starts, src_ranges as usize)) };
        let size = |sizes: *const u32, k: usize| if sizes.is_null() { 1 } else { unsafe { *sizes.add(k) } };
        let step = descriptors::SIZES.get(kind.0 as usize).copied().unwrap_or(32) as u64;
        let (mut di, mut doff, mut si, mut soff) = (0usize, 0u32, 0usize, 0u32);
        while di < ds.len() && si < ss.len() {
            let n = (size(dst_sizes, di) - doff).min(size(src_sizes, si) - soff);
            if n > 0 {
                descriptors::copy(n, ds[di] + doff as u64 * step, ss[si] + soff as u64 * step, kind);
            }
            doff += n;
            soff += n;
            if doff >= size(dst_sizes, di) {
                di += 1;
                doff = 0;
            }
            if soff >= size(src_sizes, si) {
                si += 1;
                soff = 0;
            }
        }
    })
}

/// `D3D12_RESOURCE_ALLOCATION_INFO` (and `...INFO1` entries when asked).
fn allocation_info(out: *mut D3D12_RESOURCE_ALLOCATION_INFO, descs: &[D3D12_RESOURCE_DESC1], each: *mut D3D12_RESOURCE_ALLOCATION_INFO1) -> *mut D3D12_RESOURCE_ALLOCATION_INFO {
    let mut total = 0u64;
    let mut alignment = 1u64;
    for (k, d) in descs.iter().enumerate() {
        let (size, align) = resources::allocation(d);
        let offset = total.next_multiple_of(align);
        if !each.is_null() {
            // SAFETY: the caller's array of one entry per description.
            unsafe { *each.add(k) = D3D12_RESOURCE_ALLOCATION_INFO1 { Offset: offset, Alignment: align, SizeInBytes: size } };
        }
        total = offset + size;
        alignment = alignment.max(align);
    }
    // SAFETY: the caller's result.
    if let Some(o) = unsafe { out.as_mut() } {
        *o = D3D12_RESOURCE_ALLOCATION_INFO { SizeInBytes: total, Alignment: alignment };
    }
    out
}

extern "system" fn get_resource_allocation_info(out: *mut D3D12_RESOURCE_ALLOCATION_INFO, _this: *mut Object<Device>, _mask: u32, count: u32, descs: *const D3D12_RESOURCE_DESC) -> *mut D3D12_RESOURCE_ALLOCATION_INFO {
    guard("GetResourceAllocationInfo", out, || {
        if descs.is_null() || count > 4096 {
            return out;
        }
        // SAFETY: the game's descriptions.
        let d: Vec<D3D12_RESOURCE_DESC1> = (0..count as usize).filter_map(|k| resources::upgrade(unsafe { descs.add(k) })).collect();
        allocation_info(out, &d, std::ptr::null_mut())
    })
}

extern "system" fn get_resource_allocation_info2(out: *mut D3D12_RESOURCE_ALLOCATION_INFO, _this: *mut Object<Device>, _mask: u32, count: u32, descs: *const D3D12_RESOURCE_DESC1, each: *mut D3D12_RESOURCE_ALLOCATION_INFO1) -> *mut D3D12_RESOURCE_ALLOCATION_INFO {
    guard("GetResourceAllocationInfo2", out, || {
        if descs.is_null() || count > 4096 {
            return out;
        }
        // SAFETY: the game's descriptions.
        let d = unsafe { std::slice::from_raw_parts(descs, count as usize) };
        allocation_info(out, d, each)
    })
}

extern "system" fn create_committed_resource(_this: *mut Object<Device>, _heap: *const D3D12_HEAP_PROPERTIES, _flags: D3D12_HEAP_FLAGS, desc: *const D3D12_RESOURCE_DESC, state: D3D12_RESOURCE_STATES, clear: *const D3D12_CLEAR_VALUE, _iid: *const c_void, out: *mut *mut c_void) -> i32 {
    guard("CreateCommittedResource", E_FAIL, || match resources::upgrade(desc) {
        Some(d) => resources::committed(&d, resources::layout_of(state), clear, out),
        None => E_INVALIDARG,
    })
}

#[allow(clippy::too_many_arguments)]
extern "system" fn create_committed_resource3(_this: *mut Object<Device>, _heap: *const D3D12_HEAP_PROPERTIES, _flags: D3D12_HEAP_FLAGS, desc: *const D3D12_RESOURCE_DESC1, layout: D3D12_BARRIER_LAYOUT, clear: *const D3D12_CLEAR_VALUE, _session: *mut c_void, _formats: u32, _castable: *const c_void, _iid: *const c_void, out: *mut *mut c_void) -> i32 {
    guard("CreateCommittedResource3", E_FAIL, || {
        // SAFETY: the game's description.
        match unsafe { desc.as_ref() } {
            Some(d) => resources::committed(d, layout, clear, out),
            None => E_INVALIDARG,
        }
    })
}

extern "system" fn create_heap(_this: *mut Object<Device>, desc: *const D3D12_HEAP_DESC, _iid: *const c_void, out: *mut *mut c_void) -> i32 {
    guard("CreateHeap", E_FAIL, || resources::create_heap(desc, out))
}

extern "system" fn create_placed_resource(_this: *mut Object<Device>, heap: *mut c_void, offset: u64, desc: *const D3D12_RESOURCE_DESC, state: D3D12_RESOURCE_STATES, clear: *const D3D12_CLEAR_VALUE, _iid: *const c_void, out: *mut *mut c_void) -> i32 {
    guard("CreatePlacedResource", E_FAIL, || match resources::upgrade(desc) {
        Some(d) => resources::create_placed(heap, offset, &d, resources::layout_of(state), clear, out),
        None => E_INVALIDARG,
    })
}

extern "system" fn create_placed_resource_x(_this: *mut Object<Device>, address: u64, desc: *const D3D12_RESOURCE_DESC, state: D3D12_RESOURCE_STATES, clear: *const D3D12_CLEAR_VALUE, _iid: *const c_void, out: *mut *mut c_void) -> i32 {
    guard("CreatePlacedResourceX", E_FAIL, || match resources::upgrade(desc) {
        Some(d) => resources::placed(address, &d, resources::layout_of(state), clear, out),
        None => E_INVALIDARG,
    })
}

extern "system" fn create_placed_resource_x1(_this: *mut Object<Device>, address: u64, desc: *const D3D12_RESOURCE_DESC1, layout: D3D12_BARRIER_LAYOUT, clear: *const D3D12_CLEAR_VALUE, _iid: *const c_void, out: *mut *mut c_void) -> i32 {
    guard("CreatePlacedResourceX1", E_FAIL, || {
        // SAFETY: the game's description.
        match unsafe { desc.as_ref() } {
            Some(d) => resources::placed(address, d, layout, clear, out),
            None => E_INVALIDARG,
        }
    })
}

extern "system" fn create_graphics_pipeline_state(_this: *mut Object<Device>, desc: *const D3D12_GRAPHICS_PIPELINE_STATE_DESC, _iid: *const c_void, out: *mut *mut c_void) -> i32 {
    guard("CreateGraphicsPipelineState", E_FAIL, || stream::graphics_desc(desc, out))
}

extern "system" fn create_graphics_pipeline_state_x(this: *mut Object<Device>, desc: *const D3D12_GRAPHICS_PIPELINE_STATE_DESC, _count: u32, _extended: *const c_void, iid: *const c_void, out: *mut *mut c_void) -> i32 {
    create_graphics_pipeline_state(this, desc, iid, out)
}

extern "system" fn create_compute_pipeline_state(_this: *mut Object<Device>, desc: *const D3D12_COMPUTE_PIPELINE_STATE_DESC, _iid: *const c_void, out: *mut *mut c_void) -> i32 {
    guard("CreateComputePipelineState", E_FAIL, || {
        // SAFETY: the game's description.
        match unsafe { desc.as_ref() } {
            Some(d) => pipelines::compute_from_container(&d.CS, out),
            None => E_INVALIDARG,
        }
    })
}

extern "system" fn create_compute_pipeline_state_x(this: *mut Object<Device>, desc: *const D3D12_COMPUTE_PIPELINE_STATE_DESC, _count: u32, _extended: *const c_void, iid: *const c_void, out: *mut *mut c_void) -> i32 {
    create_compute_pipeline_state(this, desc, iid, out)
}

extern "system" fn create_pipeline_state(_this: *mut Object<Device>, desc: *const D3D12_PIPELINE_STATE_STREAM_DESC, _iid: *const c_void, out: *mut *mut c_void) -> i32 {
    guard("CreatePipelineState", E_FAIL, || stream::create(desc, out))
}

extern "system" fn deserialize_compute(_this: *mut Object<Device>, desc: *const pipelines::Deserialize, _iid: *const c_void, out: *mut *mut c_void) -> i32 {
    guard("DeserializeComputePipelineStateX", E_FAIL, || pipelines::deserialize_compute(desc, out))
}

/// The console's register packets of a saved graphics pipeline are not read: refused, so the game makes the
/// pipeline from its description.
extern "system" fn deserialize_graphics(_this: *mut Object<Device>, _desc: *const c_void, _iid: *const c_void, _out: *mut *mut c_void) -> i32 {
    static COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    if n.is_power_of_two() {
        log::line(&format!("graphics: DeserializeGraphicsPipelineStateX refused {n} times (the game makes them from descriptions), from {}", base::place::here(6)));
    }
    E_INVALIDARG
}

extern "system" fn get_device_removed_reason(_this: *mut Object<Device>) -> i32 {
    // SAFETY: a plain query.
    gpu().map_or(E_FAIL, |g| unsafe { g.device.GetDeviceRemovedReason() }.map_or_else(|e| e.code().0, |_| 0))
}

extern "system" fn check_feature_support(_this: *mut Object<Device>, feature: D3D12_FEATURE, data: *mut c_void, size: u32) -> i32 {
    guard("CheckFeatureSupport", E_FAIL, || {
        let Some(g) = gpu() else { return E_FAIL };
        // SAFETY: the PC device answers into the game's structure of `size` bytes.
        unsafe { g.device.CheckFeatureSupport(feature, data, size) }.map_or_else(|e| e.code().0, |_| 0)
    })
}

extern "system" fn set_stable_power_state(_this: *mut Object<Device>, _on: i32) -> i32 {
    0
}

extern "system" fn residency(_this: *mut Object<Device>, _count: u32, _objects: *const *mut c_void) -> i32 {
    0
}

extern "system" fn set_driver_hint(_this: *mut Object<Device>, _hint: u64, _value: u64) -> u64 {
    0
}

extern "system" fn set_hang_callbacks(_this: *mut Object<Device>, _begin: *const c_void, _print: *const c_void, _dump: *const c_void) {}

extern "system" fn report_gpu_halt(_this: *mut Object<Device>, _flags: u32) {}

extern "system" fn add_blob_to_hang_dump(_this: *mut Object<Device>, _address: u64, _size: u32, _tag: u64) -> i32 {
    0
}

extern "system" fn set_debug_flags(_this: *mut Object<Device>, _flags: u32) {}

extern "system" fn get_debug_flags(_this: *mut Object<Device>) -> u32 {
    0
}

extern "system" fn set_gpu_memory_priority(_this: *mut Object<Device>, _priority: u32) -> i32 {
    0
}

extern "system" fn enable_live_debugging(_this: *mut Object<Device>, _parameters: *const c_void) -> i32 {
    E_NOTIMPL
}

extern "system" fn is_live_debug_server_active(_this: *mut Object<Device>) -> i32 {
    0
}

extern "system" fn get_adapter_luid(_this: *mut Object<Device>) -> u64 {
    // SAFETY: a plain query.
    gpu().map_or(0, |g| unsafe {
        let l = g.device.GetAdapterLuid();
        (l.HighPart as u64) << 32 | l.LowPart as u64
    })
}

/// `D3D12XBOX_FRAME_PIPELINE_TOKEN`s handed out by `WaitFrameEventX`.
static TOKEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

extern "system" fn wait_frame_event(_this: *mut Object<Device>, kind: u32, timeout: u32, _list: *const c_void, _flags: u32, token: *mut u64) -> i32 {
    guard("WaitFrameEventX", E_FAIL, || {
        if !crate::present::wait_frame(kind, timeout) {
            return DXGI_WAIT_TIMEOUT;
        }
        // SAFETY: the caller's token.
        if let Some(t) = unsafe { token.as_mut() } {
            *t = TOKEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        0
    })
}

extern "system" fn schedule_frame_event(_this: *mut Object<Device>, _kind: u32, _interval: u32, _list: *const c_void, _flags: u32) -> i32 {
    0
}

/// `DXGI_ERROR_WAIT_TIMEOUT`.
const DXGI_WAIT_TIMEOUT: i32 = 0x887A0027u32 as i32;

extern "system" fn set_frame_interval(_this: *mut Object<Device>, _output: *mut c_void, interval: u32, period: u32, _flags: u32) -> i32 {
    log::once(&format!("frame interval {interval} {period}"), &format!("graphics: frame interval {interval} us, period {period}"));
    crate::present::set_interval(interval);
    0
}

extern "system" fn get_frame_statistics(_this: *mut Object<Device>, _token: u64, _kind: u32, count: *mut u32, _stats: *mut c_void) -> i32 {
    // SAFETY: the caller's count.
    if let Some(c) = unsafe { count.as_mut() } {
        *c = 0;
    }
    0
}

#[unsafe(export_name = "D3D12XboxCreateDevice")]
extern "system" fn create_device(_adapter: *mut c_void, _parameters: *const c_void, _iid: *const u8, out: *mut *mut c_void) -> i32 {
    guard("D3D12XboxCreateDevice", E_FAIL, || {
        let Some(g) = gpu() else { return E_FAIL };
        log::line(&format!("graphics: device on {}", g.name));
        let mut out_of_line = [0u32; 16];
        out_of_line[0] = OUT_OF_LINE_COMMON;
        let ours = methods!(D3D12Device11 {
            QueryInterface => query_interface,
            GetNodeCount => get_node_count,
            GetDescriptorHandleIncrementSize => get_descriptor_handle_increment_size,
            CreateCommandQueue => create_command_queue,
            CreateCommandQueueX => create_command_queue_x,
            CreateCommandAllocator => create_command_allocator,
            CreateCommandList => create_command_list,
            CreateCommandListX => create_command_list_x,
            CreateFence => create_fence,
            GetCustomHeapProperties => get_custom_heap_properties,
            CreateDescriptorHeap => create_descriptor_heap,
            CreateRootSignature => create_root_signature,
            CreateConstantBufferView => create_constant_buffer_view,
            CreateShaderResourceView => create_shader_resource_view,
            CreateUnorderedAccessView => create_unordered_access_view,
            CreateRenderTargetView => create_render_target_view,
            CreatePlacedRawShaderResourceViewX => create_placed_raw_srv,
            CreatePlacedRawUnorderedAccessViewX => create_placed_raw_uav,
            CreatePlacedShaderResourceViewX => create_placed_srv,
            CreatePlacedUnorderedAccessViewX => create_placed_uav,
            RegisterPagePoolX => register_page_pool,
            UnregisterPagePoolX => unregister_page_pool,
            CreateDepthStencilView => create_depth_stencil_view,
            CreateSampler => create_sampler,
            CreateSamplerX => create_sampler_x,
            CreateCommandSignature => create_command_signature,
            CreateQueryHeap => create_query_heap,
            CopyDescriptors => copy_descriptors,
            CopyDescriptorsSimple => copy_descriptors_simple,
            GetResourceAllocationInfo => get_resource_allocation_info,
            GetResourceAllocationInfo2 => get_resource_allocation_info2,
            CreateCommittedResource => create_committed_resource,
            CreateCommittedResource3 => create_committed_resource3,
            CreateHeap => create_heap,
            CreatePlacedResource => create_placed_resource,
            CreatePlacedResourceX => create_placed_resource_x,
            CreatePlacedResourceX1 => create_placed_resource_x1,
            CreateGraphicsPipelineState => create_graphics_pipeline_state,
            CreateGraphicsPipelineStateX => create_graphics_pipeline_state_x,
            CreateComputePipelineState => create_compute_pipeline_state,
            CreateComputePipelineStateX => create_compute_pipeline_state_x,
            CreatePipelineState => create_pipeline_state,
            DeserializeComputePipelineStateX => deserialize_compute,
            DeserializeGraphicsPipelineStateX => deserialize_graphics,
            GetDeviceRemovedReason => get_device_removed_reason,
            CheckFeatureSupport => check_feature_support,
            SetStablePowerState => set_stable_power_state,
            MakeResident => residency,
            Evict => residency,
            SetDriverHintX => set_driver_hint,
            SetHangCallbacksX => set_hang_callbacks,
            ReportGpuHaltX => report_gpu_halt,
            AddBlobToGpuHangDumpX => add_blob_to_hang_dump,
            SetDebugFlagsX => set_debug_flags,
            GetDebugFlagsX => get_debug_flags,
            SetGpuMemoryPriorityX => set_gpu_memory_priority,
            EnableLiveDebuggingX => enable_live_debugging,
            IsLiveDebugServerActiveX => is_live_debug_server_active,
            GetAdapterLuid => get_adapter_luid,
            WaitFrameEventX => wait_frame_event,
            ScheduleFrameEventX => schedule_frame_event,
            SetFrameIntervalX => set_frame_interval,
            GetFrameStatisticsX => get_frame_statistics,
        });
        let device = object::new(&KIND, &ours, Device { null_constant_buffer: 0, out_of_line });
        // SAFETY: the game's out pointer.
        unsafe { object::give(device, out) }
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn out_of_line_flags_are_where_the_console_reads_them() {
        assert_eq!(16 + std::mem::offset_of!(super::Device, out_of_line), 0x18, "the game tests the byte at device+0x18");
    }
}
