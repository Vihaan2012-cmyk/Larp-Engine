# LarpEngine

Hooking all Xbox calls for graphics, memory, textures, audio and more, and converting them to PC calls, so Xbox console games run on PC.

## Our method: hooking, not emulation

LarpEngine doesn't emulate the console. The game's own x64 code runs natively on the PC CPU. We hook every place where it talks to the Xbox, and answer each call the PC way, so the game behaves as if it were a PC game.

- **Xbox DLLs replaced.** Small forwarder DLLs carrying the Xbox system DLLs' names (`d3d12_xs`, `xgameruntime`, `xmem`, DirectStorage, Bink, audio, …) sit beside the game and forward everything to `larp.dll`.
- **Import hooks.** The game's import table is patched where it calls Windows directly (file reads, `VirtualAlloc`/`VirtualFree`, `LoadLibrary`, …), so those calls go through us first.
- **In-place patches.** The few AMD-only CPU instructions the PC may lack (`clzero`, `monitorx`/`mwaitx`) are patched to equivalents.
- **Each hooked call becomes a PC call:**
  - **Graphics:** the console's D3D12 extensions on PC D3D12 (queues, fences, page mappings, descriptor heaps, presenting through DXGI). The game's RDNA shaders are translated to DXIL ahead of time by our own shader compiler and stored in a pipeline pack.
  - **Memory:** no unified-memory emulation. The game's allocations become ordinary PC memory: what the CPU uses lives in system RAM, what the GPU uses lives in D3D12 heaps in video memory, and its physical-page mappings become D3D12 tiled-resource mappings. Where the CPU also touches GPU pages, it gets a RAM copy kept in step.
  - **Textures:** Xbox tiling and BCPack compression decoded into PC layouts.
  - **Storage:** DirectStorage requests answered from the game's files.
  - **Audio and video:** the console audio processor, Opus and Bink, played through the PC mixer.
  - **Input, network and runtime services:** controller input, user sign-in, saves, packages and tasks, answered locally.
- **How we debug.** Statically, on the game binary: disassembly, cross-references and a decompile. Plus our own in-process tools: unwound thread dumps, GPU timing, frame captures, and hardware-breakpoint probes (`LARP_BREAK`) that show exactly which game code runs.

## Status

Early. GTA VI boots, loads and renders its boot screen at a high frame rate, but stops before the intro movie and menus.

You need your own copy of the game. This repository contains no game files, nothing extracted or decompiled from them, and none of the Xbox GDK's headers.

## Layout

- `crates/`: one Rust crate per subsystem (`graphics`, `memory`, `storage`, `movies`, `audio`, `runtime`, `shader-compiler`, `pipelines`, …). `larp` builds `larp.dll` and the forwarder DLLs.
- `tools/`: table generators and build helpers.
- `docs/`: design notes.
- `out/scratch/`: run scripts and the static-analysis helpers used on the game binary.

## Building

Build with `cargo build --release -p larp`, then copy `target/release/larp.dll` and `target/release/forward/*.dll` beside the game executable.

The shader pipeline pack (`out/pipelines.pack`) is built locally from your own copy of the game with `larp-build`.

## License

MIT, see `LICENSE`.
