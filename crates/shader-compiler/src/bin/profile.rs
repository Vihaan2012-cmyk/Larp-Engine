//! Samples where one compiler stage spends its time: `profile <root> <decode|cfg|lift|simplify> <out.txt> [every nth program]`
//! writes one instruction address per sample (relative to the image base), for `llvm-symbolizer`.

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use std::{env, fs, thread};

use shader_compiler::cfg::Analysis;
use shader_compiler::corpus;
use shader_compiler::decoder::Program;
use shader_compiler::lift::lift;

#[repr(C, align(16))]
struct Context([u8; 1232]);

const CONTEXT_CONTROL: u32 = 0x0010_0001;
const RIP: usize = 0xF8;
const THREAD_ACCESS: u32 = 0x0002 | 0x0008;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentThreadId() -> u32;
    fn OpenThread(access: u32, inherit: i32, id: u32) -> *mut c_void;
    fn SuspendThread(thread: *mut c_void) -> u32;
    fn ResumeThread(thread: *mut c_void) -> u32;
    fn GetThreadContext(thread: *mut c_void, context: *mut Context) -> i32;
    fn GetModuleHandleW(name: *const u16) -> *mut c_void;
    fn K32EnumProcessModules(process: *mut c_void, modules: *mut *mut c_void, bytes: u32, needed: *mut u32) -> i32;
    fn K32GetModuleBaseNameW(process: *mut c_void, module: *mut c_void, name: *mut u16, size: u32) -> u32;
    fn K32GetModuleInformation(process: *mut c_void, module: *mut c_void, info: *mut [usize; 3], size: u32) -> i32;
    fn GetCurrentProcess() -> *mut c_void;
}

/// Loaded modules as (base, size, name), for samples outside the program.
fn modules() -> Vec<(u64, u64, String)> {
    let mut handles = vec![std::ptr::null_mut(); 512];
    let mut needed = 0;
    unsafe {
        let process = GetCurrentProcess();
        K32EnumProcessModules(process, handles.as_mut_ptr(), (handles.len() * 8) as u32, &mut needed);
        handles.truncate(needed as usize / 8);
        handles
            .into_iter()
            .map(|h| {
                let mut info = [0usize; 3];
                K32GetModuleInformation(process, h, &mut info, 24);
                let mut name = [0u16; 260];
                let len = K32GetModuleBaseNameW(process, h, name.as_mut_ptr(), 260);
                (info[0] as u64, info[1] as u64, String::from_utf16_lossy(&name[..len as usize]))
            })
            .collect()
    }
}

#[link(name = "winmm")]
unsafe extern "system" {
    fn timeBeginPeriod(milliseconds: u32) -> u32;
}

fn main() {
    let mut args = env::args().skip(1);
    let root = PathBuf::from(args.next().expect("root"));
    let stage = args.next().expect("stage");
    let out = PathBuf::from(args.next().expect("output file"));
    let every: usize = args.next().and_then(|n| n.parse().ok()).unwrap_or(1);
    let units: Vec<_> = corpus::load(&root).into_iter().step_by(every).collect();

    let done = Arc::new(AtomicBool::new(false));
    let worker = unsafe { OpenThread(THREAD_ACCESS, 0, GetCurrentThreadId()) };
    let base = unsafe { GetModuleHandleW(std::ptr::null()) } as u64;
    let sampler = {
        let done = done.clone();
        let worker = worker as usize;
        thread::spawn(move || sample(worker as *mut c_void, base, &done))
    };

    for unit in &units {
        let program = Program::decode(&unit.code, unit.wave32).expect("decodes");
        if stage == "decode" {
            continue;
        }
        let analysis = Analysis::of(&program);
        if stage == "lift" || stage == "simplify" {
            let mut f = lift(&program, &analysis, unit.vector_inputs, unit.pixel);
            if stage == "simplify" {
                shader_compiler::simplify::simplify(&mut f, &analysis);
            }
            std::hint::black_box(f);
        }
    }

    done.store(true, Ordering::Relaxed);
    let samples = sampler.join().unwrap();
    let modules = modules();
    let text: String = samples
        .iter()
        .map(|&a| match modules.iter().find(|(b, size, _)| a.wrapping_add(base) >= *b && a.wrapping_add(base) < b + size) {
            Some((b, _, name)) if *b != base => format!("{name}+0x{:x}\n", a.wrapping_add(base) - b),
            _ => format!("0x{a:x}\n"),
        })
        .collect();
    fs::write(&out, text).unwrap();
    println!("{} samples written to {}", samples.len(), out.display());
}

fn sample(worker: *mut c_void, base: u64, done: &AtomicBool) -> Vec<u64> {
    unsafe { timeBeginPeriod(1) };
    let mut samples = Vec::new();
    let mut context = Context([0; 1232]);
    while !done.load(Ordering::Relaxed) {
        thread::sleep(Duration::from_millis(1));
        unsafe {
            if SuspendThread(worker) == u32::MAX {
                continue;
            }
            context.0[0x30..0x34].copy_from_slice(&CONTEXT_CONTROL.to_le_bytes());
            if GetThreadContext(worker, &mut context) != 0 {
                let rip = u64::from_le_bytes(context.0[RIP..RIP + 8].try_into().unwrap());
                samples.push(rip.wrapping_sub(base));
            }
            ResumeThread(worker);
        }
    }
    samples
}
