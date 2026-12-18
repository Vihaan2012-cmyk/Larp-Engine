//! Command signatures and indirect execution. A console signature whose only argument is a draw, an indexed
//! draw, a dispatch or a mesh dispatch becomes the same PC signature. One that also changes root arguments
//! (constants, constant buffers, views) runs through a pre-pass of ours (`shaders/indirect.hlsl`): per
//! command it writes each stage's words (the runtime's template with the command's arguments patched in where
//! the console's driver puts them in user data) and a PC record (root constant buffers pointing at those words,
//! or a compute record's words, then the draw or dispatch arguments), which a PC signature then executes.

use std::ffi::c_void;
use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D12::*;

use base::{gpu::gpu, log};

use crate::object::{self, Kind, E_FAIL, E_INVALIDARG};
use crate::tables;

pub const KIND: Kind = Kind { interface: "ID3D12CommandSignature", table: "D3D12CommandSignature", slots: tables::D3D12_COMMAND_SIGNATURE };

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Work {
    Draw,
    DrawIndexed,
    Dispatch,
    DispatchMesh,
}

impl Work {
    pub fn dwords(self) -> u32 {
        match self {
            Work::Draw => 4,
            Work::DrawIndexed => 5,
            Work::Dispatch | Work::DispatchMesh => 3,
        }
    }

    fn argument(self) -> D3D12_INDIRECT_ARGUMENT_TYPE {
        match self {
            Work::Draw => D3D12_INDIRECT_ARGUMENT_TYPE_DRAW,
            Work::DrawIndexed => D3D12_INDIRECT_ARGUMENT_TYPE_DRAW_INDEXED,
            Work::Dispatch => D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH,
            Work::DispatchMesh => D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH_MESH,
        }
    }

    pub fn graphics(self) -> bool {
        self != Work::Dispatch
    }
}

/// A root argument the game's records change: (byte offset in a record, the argument).
#[derive(Clone, Copy, Debug)]
pub enum Root {
    Constants { offset: u32, param: u32, dest: u32, count: u32 },
    ConstantBuffer { offset: u32, param: u32 },
    View { offset: u32, param: u32 },
}

pub struct Signature {
    /// The PC signature, when the game's has no root arguments.
    pub pc: Option<ID3D12CommandSignature>,
    pub work: Work,
    pub stride: u32,
    /// Where the work's arguments are in a record.
    pub work_offset: u32,
    pub roots: Vec<Root>,
    /// Records the pre-pass makes: for a vertex pipeline, a mesh pipeline (graphics), or compute.
    made: [OnceLock<Option<ID3D12CommandSignature>>; 2],
}

// SAFETY: D3D12 objects are free-threaded.
unsafe impl Send for Signature {}
// SAFETY: as above.
unsafe impl Sync for Signature {}

impl Signature {
    /// The PC record's stride for the pre-pass's records.
    pub fn record_stride(&self) -> u32 {
        if self.work.graphics() { 16 + 4 * self.work.dwords() } else { 4 * shader_compiler::emit::abi::ROOT_DWORDS + 4 * self.work.dwords() }
    }

    /// The PC signature the pre-pass's records go through (`mesh`: the first stage is the mesh stage).
    pub fn pre_pass(&self, mesh: bool) -> Option<ID3D12CommandSignature> {
        self.made[mesh as usize]
            .get_or_init(|| {
                let (g, s) = (gpu()?, crate::pipelines::service()?);
                let mut args = Vec::new();
                let root = if self.work.graphics() {
                    for param in [if mesh { 1 } else { 0 }, 2] {
                        args.push(D3D12_INDIRECT_ARGUMENT_DESC { Type: D3D12_INDIRECT_ARGUMENT_TYPE_CONSTANT_BUFFER_VIEW, Anonymous: D3D12_INDIRECT_ARGUMENT_DESC_0 { ConstantBufferView: D3D12_INDIRECT_ARGUMENT_DESC_0_2 { RootParameterIndex: param } } });
                    }
                    &s.driver.graphics_root
                } else {
                    args.push(D3D12_INDIRECT_ARGUMENT_DESC {
                        Type: D3D12_INDIRECT_ARGUMENT_TYPE_CONSTANT,
                        Anonymous: D3D12_INDIRECT_ARGUMENT_DESC_0 { Constant: D3D12_INDIRECT_ARGUMENT_DESC_0_1 { RootParameterIndex: 0, DestOffsetIn32BitValues: 0, Num32BitValuesToSet: shader_compiler::emit::abi::ROOT_DWORDS } },
                    });
                    &s.driver.root
                };
                args.push(D3D12_INDIRECT_ARGUMENT_DESC { Type: self.work.argument(), ..Default::default() });
                let desc = D3D12_COMMAND_SIGNATURE_DESC { ByteStride: self.record_stride(), NumArgumentDescs: args.len() as u32, pArgumentDescs: args.as_ptr(), NodeMask: 0 };
                let mut out: Option<ID3D12CommandSignature> = None;
                // SAFETY: our description, with the root signature its root arguments change.
                match unsafe { g.device.CreateCommandSignature(&desc, root, &mut out) } {
                    Ok(()) => out,
                    Err(e) => {
                        log::line(&format!("graphics: pre-pass command signature refused: {e}"));
                        None
                    }
                }
            })
            .clone()
    }
}

fn argument_bytes(a: &D3D12_INDIRECT_ARGUMENT_DESC) -> u32 {
    match a.Type {
        D3D12_INDIRECT_ARGUMENT_TYPE_DRAW => 16,
        D3D12_INDIRECT_ARGUMENT_TYPE_DRAW_INDEXED => 20,
        D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH | D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH_MESH => 12,
        D3D12_INDIRECT_ARGUMENT_TYPE_VERTEX_BUFFER_VIEW | D3D12_INDIRECT_ARGUMENT_TYPE_INDEX_BUFFER_VIEW => 16,
        // SAFETY: a constant argument's union part.
        D3D12_INDIRECT_ARGUMENT_TYPE_CONSTANT => 4 * unsafe { a.Anonymous.Constant.Num32BitValuesToSet },
        // SAFETY: padding's size is the union's first word.
        PADDING => unsafe { a.Anonymous.Constant.RootParameterIndex },
        TOPOLOGY | BREAK_BATCH | FLUSH => 4,
        DESCRIPTOR_TABLE => 8,
        PIPELINE_STATE => 24,
        DISPATCHX | DISPATCH_MESH_X => 16,
        DISPATCH_SINGLE => 12,
        LAUNCH_PARAMETERS => 8,
        _ => 8,
    }
}

const PADDING: D3D12_INDIRECT_ARGUMENT_TYPE = D3D12_INDIRECT_ARGUMENT_TYPE(100);
const TOPOLOGY: D3D12_INDIRECT_ARGUMENT_TYPE = D3D12_INDIRECT_ARGUMENT_TYPE(101);
const DESCRIPTOR_TABLE: D3D12_INDIRECT_ARGUMENT_TYPE = D3D12_INDIRECT_ARGUMENT_TYPE(102);
const PIPELINE_STATE: D3D12_INDIRECT_ARGUMENT_TYPE = D3D12_INDIRECT_ARGUMENT_TYPE(103);
const DISPATCHX: D3D12_INDIRECT_ARGUMENT_TYPE = D3D12_INDIRECT_ARGUMENT_TYPE(104);
const DISPATCH_SINGLE: D3D12_INDIRECT_ARGUMENT_TYPE = D3D12_INDIRECT_ARGUMENT_TYPE(105);
const BREAK_BATCH: D3D12_INDIRECT_ARGUMENT_TYPE = D3D12_INDIRECT_ARGUMENT_TYPE(106);
const DISPATCH_MESH_X: D3D12_INDIRECT_ARGUMENT_TYPE = D3D12_INDIRECT_ARGUMENT_TYPE(107);
const FLUSH: D3D12_INDIRECT_ARGUMENT_TYPE = D3D12_INDIRECT_ARGUMENT_TYPE(108);
const LAUNCH_PARAMETERS: D3D12_INDIRECT_ARGUMENT_TYPE = D3D12_INDIRECT_ARGUMENT_TYPE(109);

/// `CreateCommandSignature`.
pub fn create(desc: *const D3D12_COMMAND_SIGNATURE_DESC, out: *mut *mut c_void) -> i32 {
    // SAFETY: the game's description and its arguments.
    let Some(d) = (unsafe { desc.as_ref() }) else { return E_INVALIDARG };
    if d.pArgumentDescs.is_null() || d.NumArgumentDescs == 0 || d.NumArgumentDescs > 64 {
        return E_INVALIDARG;
    }
    // SAFETY: as above.
    let args = unsafe { std::slice::from_raw_parts(d.pArgumentDescs, d.NumArgumentDescs as usize) };
    let mut roots = Vec::new();
    let mut offset = 0u32;
    let mut work = None;
    for a in args {
        // SAFETY: each argument's union part, by its type.
        unsafe {
            match a.Type {
                D3D12_INDIRECT_ARGUMENT_TYPE_DRAW => work = Some((Work::Draw, offset)),
                D3D12_INDIRECT_ARGUMENT_TYPE_DRAW_INDEXED => work = Some((Work::DrawIndexed, offset)),
                D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH | DISPATCHX | DISPATCH_SINGLE => work = Some((Work::Dispatch, offset)),
                PADDING | BREAK_BATCH | FLUSH => {}
                D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH_MESH => work = Some((Work::DispatchMesh, offset)),
                D3D12_INDIRECT_ARGUMENT_TYPE_CONSTANT => {
                    let c = a.Anonymous.Constant;
                    roots.push(Root::Constants { offset, param: c.RootParameterIndex, dest: c.DestOffsetIn32BitValues, count: c.Num32BitValuesToSet });
                }
                D3D12_INDIRECT_ARGUMENT_TYPE_CONSTANT_BUFFER_VIEW => roots.push(Root::ConstantBuffer { offset, param: a.Anonymous.ConstantBufferView.RootParameterIndex }),
                D3D12_INDIRECT_ARGUMENT_TYPE_SHADER_RESOURCE_VIEW => roots.push(Root::View { offset, param: a.Anonymous.ShaderResourceView.RootParameterIndex }),
                D3D12_INDIRECT_ARGUMENT_TYPE_UNORDERED_ACCESS_VIEW => roots.push(Root::View { offset, param: a.Anonymous.UnorderedAccessView.RootParameterIndex }),
                other => {
                    log::once(&format!("indirect {}", other.0), &format!("graphics: indirect argument type {} not run (its commands keep the state before them)", other.0));
                }
            }
        }
        offset += argument_bytes(a);
    }
    let Some((work, work_offset)) = work else {
        log::once(&format!("indirect without work {}", args.iter().map(|a| a.Type.0.to_string()).collect::<Vec<_>>().join(",")), &format!("graphics: a command signature with no work the PC can run (argument types {}): its executions are left out", args.iter().map(|a| a.Type.0.to_string()).collect::<Vec<_>>().join(", ")));
        let o = object::new(&KIND, &[], Signature { pc: None, work: Work::Dispatch, stride: 0, work_offset: 0, roots, made: [OnceLock::new(), OnceLock::new()] });
        // SAFETY: the caller's out pointer.
        return unsafe { object::give(o, out) };
    };
    let pc = if roots.is_empty() && work_offset == 0 {
        let Some(g) = gpu() else { return E_FAIL };
        let mut s: Option<ID3D12CommandSignature> = None;
        let arg = D3D12_INDIRECT_ARGUMENT_DESC { Type: work.argument(), ..Default::default() };
        let pc_desc = D3D12_COMMAND_SIGNATURE_DESC { ByteStride: d.ByteStride, NumArgumentDescs: 1, pArgumentDescs: &arg, NodeMask: 0 };
        // SAFETY: one work argument at the start of each record, the game's stride.
        match unsafe { g.device.CreateCommandSignature(&pc_desc, None, &mut s) } {
            Ok(()) => s,
            Err(e) => {
                log::line(&format!("graphics: command signature stride {} refused: {e}", d.ByteStride));
                None
            }
        }
    } else {
        None
    };
    let o = object::new(&KIND, &[], Signature { pc, work, stride: d.ByteStride, work_offset, roots, made: [OnceLock::new(), OnceLock::new()] });
    // SAFETY: the caller's out pointer.
    unsafe { object::give(o, out) }
}

pub fn of<'a>(p: *mut c_void) -> Option<&'a Signature> {
    object::cast::<Signature>(p, &KIND).map(|s| &*s)
}

#[cfg(test)]
mod tests {
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};
    use windows::core::Interface;

    /// On the card: the pre-pass writes each command's words (template, constants and a root constant buffer
    /// patched in) and its record (the words' addresses, then the draw).
    #[test]
    fn the_pre_pass_patches_words_and_records() {
        let t = crate::uploads::tools().expect("our programs");
        let prepass = t.indirect.clone().expect("the indirect program");
        let size = 1u64 << 20;
        let base = memory::regions::commit(size, "test").expect("video memory");
        let (args, template, patches, words, records) = (base, base + 0x1000, base + 0x2000, base + 0x4000, base + 0x8000);
        let w = |a: u64, v: &[u32]| unsafe { std::ptr::copy_nonoverlapping(v.as_ptr(), a as *mut u32, v.len()) };
        // Two commands of 32 bytes: 2 constants, a constant buffer address, a draw (4 dwords).
        for k in 0..2u64 {
            w(args + 32 * k, &[10 + k as u32, 20 + k as u32, 0x1000 * (k as u32 + 1), 0x7, 3, 1, 0, 0]);
        }
        let tpl: Vec<u32> = (0..2 * shader_compiler::emit::abi::ROOT_DWORDS).collect();
        w(template, &tpl);
        // Constants to stage 0 at user dword 8; the buffer to stage 1 at user dword 12.
        w(patches, &[0, 0, 8, 2, 8, 1 | 1 << 8, 12, 4]);
        let va = memory::windows::pc_address(words);
        let params: [u32; 20] = [(base >> 32) as u32, args as u32, 32, 0, 0, 2, 0, (base >> 32) as u32, template as u32, patches as u32, 2, 2, words as u32, records as u32, 32, 16, 4, 1, va as u32, (va >> 32) as u32];
        let d = &base::gpu::gpu().unwrap().device;
        unsafe {
            let queue: ID3D12CommandQueue = d.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC { Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default() }).unwrap();
            let allocator: ID3D12CommandAllocator = d.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
            let list: ID3D12GraphicsCommandList = d.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None).unwrap();
            crate::heap::with(|h| list.SetDescriptorHeaps(&[Some(h.views.heap.clone()), Some(h.samplers.heap.clone())]));
            list.SetComputeRootSignature(&t.root);
            list.SetPipelineState(&prepass);
            list.SetComputeRoot32BitConstants(0, 20, params.as_ptr() as *const _, 0);
            list.Dispatch(1, 1, 1);
            list.Close().unwrap();
            queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
            let f: ID3D12Fence = d.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            queue.Signal(&f, 1).unwrap();
            let e = CreateEventW(None, false, false, None).unwrap();
            f.SetEventOnCompletion(1, e).unwrap();
            WaitForSingleObject(e, INFINITE);
            let r = |a: u64, n: usize| std::slice::from_raw_parts(a as *const u32, n).to_vec();
            for k in 0..2u64 {
                let stage0 = r(words + (k * 2) * 256, shader_compiler::emit::abi::ROOT_DWORDS as usize);
                let stage1 = r(words + (k * 2 + 1) * 256, shader_compiler::emit::abi::ROOT_DWORDS as usize);
                assert_eq!(&stage0[7..11], &[7, 10 + k as u32, 20 + k as u32, 10], "command {k}: constants in stage 0");
                assert_eq!(&stage1[12..16], &[0x1000 * (k as u32 + 1), 0x0010_0007, u32::MAX, 0x0002_403C], "command {k}: the buffer in stage 1");
                assert_eq!(stage1[11], shader_compiler::emit::abi::ROOT_DWORDS + 11, "the rest of stage 1 is its template");
                let rec = r(records + 32 * k, 8);
                let a0 = va + k * 2 * 256;
                assert_eq!(&rec[..2], &[a0 as u32, (a0 >> 32) as u32], "command {k}: stage 0's words");
                assert_eq!(&rec[4..8], &[3, 1, 0, 0], "command {k}: the draw");
            }
        }
    }
}

