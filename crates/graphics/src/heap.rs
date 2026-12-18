//! The PC's two shader-visible descriptor heaps every compiled program indexes (`shader_compiler::emit::abi`):
//! views (`CBV_SRV_UAV`) and samplers. The view heap begins with the memory windows' raw views (`WINDOWS`
//! slots, copied from `memory::windows` whenever a window is added); the rest of both heaps is handed out in
//! ranges (console descriptor heaps, literal samplers, per-draw views). Each has a CPU-only shadow of the same
//! size: console heaps' views are written there and published to the visible heap, so the game's descriptor
//! copies read the shadow (D3D12 never lets a shader-visible heap be a copy source).

use windows::Win32::Graphics::Direct3D12::*;

use base::sync::Lock;
use base::{gpu::gpu, log};

/// View heap slots taken by the memory windows (`abi::MEMORY_BASE` is 0).
pub const WINDOWS: u32 = memory::windows::COUNT;
/// The view heap's size: NVIDIA's limit for a shader-visible heap.
pub const VIEWS: u32 = 1_000_000;
/// The sampler heap's size when the card does not say: the D3D12 limit every card has.
pub const SAMPLERS: u32 = 2048;

/// The sampler heap's size: the card's own limit when it gives one.
fn samplers() -> u32 {
    let Some(g) = gpu() else { return SAMPLERS };
    let mut o = D3D12_FEATURE_DATA_D3D12_OPTIONS19::default();
    // SAFETY: a plain query into our structure.
    let ok = unsafe { g.device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS19, &mut o as *mut _ as *mut _, size_of_val(&o) as u32) }.is_ok();
    if ok && o.MaxSamplerDescriptorHeapSize > SAMPLERS { o.MaxSamplerDescriptorHeapSize } else { SAMPLERS }
}

pub struct Heap {
    pub heap: ID3D12DescriptorHeap,
    pub cpu: usize,
    _shadow: ID3D12DescriptorHeap,
    shadow_cpu: usize,
    kind: D3D12_DESCRIPTOR_HEAP_TYPE,
    pub gpu_start: u64,
    pub step: u32,
    pub ranges: Ranges,
}

/// Free slot ranges: (first, count), in order.
pub struct Ranges {
    free: Vec<(u32, u32)>,
}

pub struct Heaps {
    pub views: Heap,
    pub samplers: Heap,
    /// Always-null slots, for programs with no heap bound: a resource view, an unordered access view, a
    /// sampler.
    pub null_view: u32,
    pub null_unordered: u32,
    pub null_sampler: u32,
    windows: u64,
}

// SAFETY: D3D12 objects are free-threaded; the heaps are behind a lock.
unsafe impl Send for Heaps {}

static HEAPS: Lock<Option<Heaps>> = Lock::new(None);

fn make(kind: D3D12_DESCRIPTOR_HEAP_TYPE, count: u32, reserved: u32) -> windows::core::Result<Heap> {
    let d = &gpu().ok_or_else(|| windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL))?.device;
    // SAFETY: plain D3D12 creation calls.
    unsafe {
        let heap: ID3D12DescriptorHeap = d.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: kind, NumDescriptors: count, Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE, NodeMask: 0 })?;
        let shadow: ID3D12DescriptorHeap = d.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC { Type: kind, NumDescriptors: count, Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE, NodeMask: 0 })?;
        let cpu = heap.GetCPUDescriptorHandleForHeapStart().ptr;
        let shadow_cpu = shadow.GetCPUDescriptorHandleForHeapStart().ptr;
        let gpu_start = heap.GetGPUDescriptorHandleForHeapStart().ptr;
        let step = d.GetDescriptorHandleIncrementSize(kind);
        let h = Heap { heap, cpu, _shadow: shadow, shadow_cpu, kind, gpu_start, step, ranges: Ranges::new(reserved, count - reserved) };
        h.clear(reserved, count - reserved, kind, false);
        Ok(h)
    }
}

/// Null descriptors for slots nothing wrote yet: a slot the game never filled reads zeros, never stale
/// bytes (an uninitialized descriptor the GPU follows can hang it).
pub fn null_into(kind: D3D12_DESCRIPTOR_HEAP_TYPE, at: D3D12_CPU_DESCRIPTOR_HANDLE, unordered: bool) {
    let Some(g) = gpu() else { return };
    let d = &g.device;
    // SAFETY: null views at a CPU handle of ours.
    unsafe {
        match kind {
            D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV if unordered => {
                let v = D3D12_UNORDERED_ACCESS_VIEW_DESC { Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32_UINT, ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D, ..Default::default() };
                d.CreateUnorderedAccessView(None, None, Some(&v), at);
            }
            D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV => {
                let v = D3D12_SHADER_RESOURCE_VIEW_DESC {
                    Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM,
                    ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                    Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                    ..Default::default()
                };
                d.CreateShaderResourceView(None, Some(&v), at);
            }
            D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER => {
                let s = D3D12_SAMPLER_DESC {
                    Filter: D3D12_FILTER_MIN_MAG_MIP_LINEAR,
                    AddressU: D3D12_TEXTURE_ADDRESS_MODE_WRAP,
                    AddressV: D3D12_TEXTURE_ADDRESS_MODE_WRAP,
                    AddressW: D3D12_TEXTURE_ADDRESS_MODE_WRAP,
                    MaxLOD: f32::MAX,
                    ..Default::default()
                };
                d.CreateSampler(&s, at);
            }
            D3D12_DESCRIPTOR_HEAP_TYPE_RTV => {
                let v = D3D12_RENDER_TARGET_VIEW_DESC { Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM, ViewDimension: D3D12_RTV_DIMENSION_TEXTURE2D, ..Default::default() };
                d.CreateRenderTargetView(None, Some(&v), at);
            }
            D3D12_DESCRIPTOR_HEAP_TYPE_DSV => {
                let v = D3D12_DEPTH_STENCIL_VIEW_DESC { Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_D32_FLOAT, ViewDimension: D3D12_DSV_DIMENSION_TEXTURE2D, ..Default::default() };
                d.CreateDepthStencilView(None, Some(&v), at);
            }
            _ => {}
        }
    }
}

impl Heap {
    /// Null descriptors in slots `first..first + count` (shadow and visible).
    pub fn clear(&self, first: u32, count: u32, kind: D3D12_DESCRIPTOR_HEAP_TYPE, unordered: bool) {
        for k in first..first + count {
            null_into(kind, self.shadow(k), unordered);
        }
        self.publish(first, count);
    }

    /// Slot `slot` of the CPU-only shadow.
    pub fn shadow(&self, slot: u32) -> D3D12_CPU_DESCRIPTOR_HANDLE {
        D3D12_CPU_DESCRIPTOR_HANDLE { ptr: self.shadow_cpu + slot as usize * self.step as usize }
    }

    /// Copies shadow slots `first..first + count` to the visible heap.
    pub fn publish(&self, first: u32, count: u32) {
        let Some(g) = gpu() else { return };
        // SAFETY: our two heaps, `count` slots each.
        unsafe { g.device.CopyDescriptorsSimple(count, self.cpu(first), self.shadow(first), self.kind) };
    }

    pub fn cpu(&self, slot: u32) -> D3D12_CPU_DESCRIPTOR_HANDLE {
        D3D12_CPU_DESCRIPTOR_HANDLE { ptr: self.cpu + slot as usize * self.step as usize }
    }

    pub fn gpu(&self, slot: u32) -> D3D12_GPU_DESCRIPTOR_HANDLE {
        D3D12_GPU_DESCRIPTOR_HANDLE { ptr: self.gpu_start + slot as u64 * self.step as u64 }
    }
}

impl Ranges {
    pub fn new(first: u32, count: u32) -> Self {
        Self { free: vec![(first, count)] }
    }

    /// `count` consecutive slots; None when the heap is full.
    pub fn take(&mut self, count: u32) -> Option<u32> {
        let k = self.free.iter().position(|&(_, n)| n >= count)?;
        let (first, n) = self.free[k];
        if n == count {
            self.free.remove(k);
        } else {
            self.free[k] = (first + count, n - count);
        }
        Some(first)
    }

    /// The most consecutive free slots.
    pub fn largest(&self) -> u32 {
        self.free.iter().map(|&(_, n)| n).max().unwrap_or(0)
    }

    /// Gives back slots `first..first + count`.
    pub fn give(&mut self, first: u32, count: u32) {
        let k = self.free.partition_point(|&(f, _)| f < first);
        self.free.insert(k, (first, count));
        let mut merged: Vec<(u32, u32)> = Vec::with_capacity(self.free.len());
        for &(f, n) in &self.free {
            match merged.last_mut() {
                Some((lf, ln)) if *lf + *ln == f => *ln += n,
                _ => merged.push((f, n)),
            }
        }
        self.free = merged;
    }
}

/// The heaps, made on first use (None without a card).
pub fn with<R>(f: impl FnOnce(&mut Heaps) -> R) -> Option<R> {
    let mut guard = HEAPS.lock();
    if guard.is_none() {
        match (make(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, VIEWS, WINDOWS), make(D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER, samplers(), 0)) {
            (Ok(mut views), Ok(mut samplers)) => {
                let (null_view, null_unordered, null_sampler) = (views.ranges.take(1).unwrap_or(0), views.ranges.take(1).unwrap_or(0), samplers.ranges.take(1).unwrap_or(0));
                views.clear(null_unordered, 1, D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, true);
                *guard = Some(Heaps { views, samplers, null_view, null_unordered, null_sampler, windows: u64::MAX })
            }
            (v, s) => {
                log::once("heaps", &format!("graphics: no shader-visible heaps: {:?} {:?}", v.err(), s.err()));
                return None;
            }
        }
    }
    let heaps = guard.as_mut()?;
    refresh_windows(heaps);
    Some(f(heaps))
}

/// Copies the memory windows' views in when one was added.
fn refresh_windows(h: &mut Heaps) {
    let Some((views, generation)) = memory::windows::views() else { return };
    if generation == h.windows {
        return;
    }
    let Some(g) = gpu() else { return };
    // SAFETY: copies our CPU-side window views into the first slots of our shader-visible heap.
    unsafe {
        g.device.CopyDescriptorsSimple(WINDOWS, h.views.cpu(0), views.GetCPUDescriptorHandleForHeapStart(), D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
    }
    h.windows = generation;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_are_taken_and_merged_back() {
        let mut r = Ranges::new(10, 100);
        assert_eq!(r.take(30), Some(10));
        assert_eq!(r.take(30), Some(40));
        assert_eq!(r.take(50), None);
        r.give(10, 30);
        assert_eq!(r.take(30), Some(10));
        r.give(40, 30);
        r.give(10, 30);
        assert_eq!(r.take(100), Some(10), "the three ranges merged back into one");
    }
}
