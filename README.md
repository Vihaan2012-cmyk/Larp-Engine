# LarpEngine

LarpEngine runs a legally dumped Xbox Series copy of GTA VI on a Windows PC. It's a set of DLLs that sit beside the game executable and answer its Xbox calls the PC way, so the game behaves like a PC game. It isn't an emulator: the game's own x64 code runs natively.

- **Graphics:** the console's D3D12 extensions on PC D3D12, with the game's RDNA shaders translated to DXIL ahead of time.
- **Memory:** the console's unified memory and physical-page mappings on PC memory and tiled resources.
- **Other systems:** DirectStorage, Bink video, audio (Opus and the console APU), input and the Xbox runtime services, all mapped to their PC counterparts.

**Status:** early. The game boots, loads and renders its boot screen at a high frame rate, but stops before the intro movie and menus.

You need your own copy of the game. This repository contains no game files, nothing extracted or decompiled from them, and none of the Xbox GDK's headers.

## Layout

- `crates/`: one Rust crate per subsystem (`graphics`, `memory`, `storage`, `movies`, `audio`, `runtime`, `shader-compiler`, `pipelines`, …). `larp` builds `larp.dll` and the forwarder DLLs.
- `tools/`: table generators and build helpers.
- `docs/`: design notes.
- `out/scratch/`: run scripts and the static-analysis helpers used to study the game binary.

## Building

Build with `cargo build --release -p larp`, then copy `target/release/larp.dll` and `target/release/forward/*.dll` beside the game executable.

The shader pipeline pack (`out/pipelines.pack`) is built locally from your own copy of the game with `larp-build`.

## License

MIT, see `LICENSE`.
