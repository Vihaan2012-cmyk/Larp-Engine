//! On the card: the root signatures every pipeline is built with are accepted (a root signature holds at most
//! 64 dwords; the graphics one keeps a block of words for each stage).

use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::*;

#[test]
fn root_signatures_are_accepted() {
    let mut d: Option<ID3D12Device> = None;
    unsafe { D3D12CreateDevice(None, D3D_FEATURE_LEVEL_12_0, &mut d).unwrap() };
    let d = d.unwrap();
    pipelines::driver::root_signature(&d).unwrap();
    pipelines::driver::graphics_root_signature(&d).unwrap();
}
