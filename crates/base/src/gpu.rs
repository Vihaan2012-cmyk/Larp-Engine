//! The PC's D3D12 device everything graphics shares: made on first use (graphics memory is asked for before
//! the game makes its device) on the card with the most video memory.

use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_1;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;

pub struct Gpu {
    pub device: ID3D12Device10,
    pub adapter: IDXGIAdapter1,
    pub name: String,
}

// SAFETY: D3D12 devices are free-threaded.
unsafe impl Send for Gpu {}
// SAFETY: as above.
unsafe impl Sync for Gpu {}

/// Whether the device records what it did (DRED breadcrumbs, contexts and page faults), for a report when it
/// is removed: `LARP_DRED=1` (off by default: with it on the game's first lists failed to close, 2026-12-18).
pub fn dred() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_DRED").is_ok_and(|v| v == "1"))
}

fn make() -> windows::core::Result<Gpu> {
    // SAFETY: plain DXGI and D3D12 creation calls.
    unsafe {
        if dred() {
            let mut settings: Option<ID3D12DeviceRemovedExtendedDataSettings1> = None;
            if D3D12GetDebugInterface(&mut settings).is_ok()
                && let Some(s) = settings
            {
                s.SetAutoBreadcrumbsEnablement(D3D12_DRED_ENABLEMENT_FORCED_ON);
                s.SetPageFaultEnablement(D3D12_DRED_ENABLEMENT_FORCED_ON);
                s.SetBreadcrumbContextEnablement(D3D12_DRED_ENABLEMENT_FORCED_ON);
            }
        }
        if std::env::var_os("LARP_D3D_DEBUG").is_some() {
            let mut debug: Option<ID3D12Debug> = None;
            if D3D12GetDebugInterface(&mut debug).is_ok()
                && let Some(d) = debug
            {
                d.EnableDebugLayer();
            }
        }
        let factory: IDXGIFactory4 = CreateDXGIFactory1()?;
        let (adapter, desc) = (0..)
            .map_while(|i| factory.EnumAdapters1(i).ok())
            .filter_map(|a| a.GetDesc1().ok().map(|d| (a, d)))
            .filter(|(_, d)| d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0)
            .max_by_key(|(_, d)| d.DedicatedVideoMemory)
            .ok_or_else(|| windows::core::Error::from_hresult(DXGI_ERROR_NOT_FOUND))?;
        let mut device: Option<ID3D12Device> = None;
        D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_1, &mut device)?;
        let name = String::from_utf16_lossy(&desc.Description).trim_end_matches('\0').to_string();
        let device = device.ok_or_else(|| windows::core::Error::from_hresult(DXGI_ERROR_NOT_FOUND))?;
        if std::env::var_os("LARP_D3D_DEBUG").is_some()
            && let Ok(q) = device.cast::<ID3D12InfoQueue1>()
        {
            let mut cookie = 0u32;
            let _ = q.RegisterMessageCallback(Some(debug_message), D3D12_MESSAGE_CALLBACK_FLAG_NONE, std::ptr::null_mut(), &mut cookie);
        }
        Ok(Gpu { device: device.cast()?, adapter, name })
    }
}

/// `LARP_D3D_DEBUG`: the debug layer's errors and corruption reports, into larp.log (each message once).
unsafe extern "system" fn debug_message(_category: D3D12_MESSAGE_CATEGORY, severity: D3D12_MESSAGE_SEVERITY, id: D3D12_MESSAGE_ID, text: windows::core::PCSTR, _context: *mut std::ffi::c_void) {
    if severity.0 > D3D12_MESSAGE_SEVERITY_ERROR.0 {
        return;
    }
    // SAFETY: the layer's message text, alive for the call.
    let text = unsafe { text.to_string() }.unwrap_or_default();
    crate::log::once(&format!("d3d12 message {}", id.0), &format!("d3d12: {text}"));
}

/// The device (made on the first call), or None on a PC without a D3D12 card (every caller has a way on
/// without one, if only to fail the game's request cleanly).
/// The adapter's local (video) memory: (bytes this process uses, the budget the OS gives it).
pub fn video_memory() -> Option<(u64, u64)> {
    let a: IDXGIAdapter3 = gpu()?.adapter.cast().ok()?;
    let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
    // SAFETY: the adapter's own report.
    unsafe { a.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info) }.ok()?;
    Some((info.CurrentUsage, info.Budget))
}

pub fn gpu() -> Option<&'static Gpu> {
    static GPU: OnceLock<Option<Gpu>> = OnceLock::new();
    GPU.get_or_init(|| match make() {
        Ok(g) => {
            crate::log::line(&format!("gpu: {}", g.name));
            Some(g)
        }
        Err(e) => {
            crate::log::line(&format!("gpu: no D3D12 device: {e}"));
            None
        }
    })
    .as_ref()
}

static ON_REMOVAL: std::sync::Mutex<Vec<fn()>> = std::sync::Mutex::new(Vec::new());

/// `f` runs (once) when the device is first found gone, to log what it knows.
pub fn on_removal(f: fn()) {
    if let Ok(mut v) = ON_REMOVAL.lock() {
        v.push(f);
    }
}

/// Whether the device is gone; the first time it is found gone, what it was doing is logged.
pub fn removed() -> bool {
    let Some(g) = gpu() else { return false };
    // SAFETY: a plain query.
    let Err(reason) = (unsafe { g.device.GetDeviceRemovedReason() }) else { return false };
    static REPORTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !REPORTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        crate::log::line(&format!("gpu: the device was removed: {reason}"));
        if dred() {
            report(g);
        }
        let hooks = ON_REMOVAL.lock().map(|v| v.clone()).unwrap_or_default();
        for f in hooks {
            f();
        }
    }
    true
}

fn wide(p: windows::core::PCWSTR) -> String {
    // SAFETY: a string DRED keeps alive while the device lives.
    if p.is_null() { String::new() } else { unsafe { p.to_string() }.unwrap_or_default() }
}

/// What DRED recorded: each list that did not finish, the operation it stopped in and the marker before it,
/// and the page fault's address with the allocations around it.
fn report(g: &Gpu) {
    let Ok(dred) = g.device.cast::<ID3D12DeviceRemovedExtendedData2>() else {
        crate::log::line("gpu: no DRED report (not enabled)");
        return;
    };
    // SAFETY: DRED's own linked lists, read once the device is gone.
    unsafe {
        if let Ok(out) = dred.GetAutoBreadcrumbsOutput1() {
            let mut node = out.pHeadAutoBreadcrumbNode;
            let mut shown = 0;
            while let Some(n) = node.as_ref() {
                let done = n.pLastBreadcrumbValue.as_ref().copied().unwrap_or(0);
                if done < n.BreadcrumbCount && shown < 16 {
                    shown += 1;
                    let op = (done < n.BreadcrumbCount).then(|| *n.pCommandHistory.add(done as usize));
                    let contexts = std::slice::from_raw_parts(n.pBreadcrumbContexts, n.BreadcrumbContextsCount as usize);
                    let context = contexts.iter().filter(|c| c.BreadcrumbIndex <= done).max_by_key(|c| c.BreadcrumbIndex).map(|c| wide(c.pContextString)).unwrap_or_default();
                    crate::log::line(&format!(
                        "gpu: list {:?} on queue {:?} stopped at operation {done} of {}: {:?}, after marker {context:?}",
                        wide(n.pCommandListDebugNameW),
                        wide(n.pCommandQueueDebugNameW),
                        n.BreadcrumbCount,
                        op.map(|o| o.0)
                    ));
                }
                node = n.pNext;
            }
        }
        let mut pf = D3D12_DRED_PAGE_FAULT_OUTPUT2::default();
        if dred.GetPageFaultAllocationOutput2(&mut pf).is_ok() {
            crate::log::line(&format!("gpu: page fault at GPU address {:#x}", pf.PageFaultVA));
            for (what, head) in [("live", pf.pHeadExistingAllocationNode), ("freed", pf.pHeadRecentFreedAllocationNode)] {
                let mut node = head;
                let mut k = 0;
                while let Some(n) = node.as_ref() {
                    if k < 8 {
                        crate::log::line(&format!("gpu:   {what} allocation {:?} (type {})", wide(n.ObjectNameW), n.AllocationType.0));
                    }
                    k += 1;
                    node = n.pNext;
                }
            }
        }
    }
}
