# LarpEngine runtime: the plan

The game runs as a PC game. Every system it uses is replaced where the game reaches it (an import, a function
table, or a hook on the engine's own code) by the PC way of doing the same thing. Nothing of the console is
emulated: no command packets, no memory scans, no CPU copies of GPU memory, no compiles during play.

The real `game_scarlett_master.exe` is loaded by Windows. `larp.dll` sits beside it; the Xbox-named DLLs the game
imports are forwarders to it (`install.cmd` puts them in place, `uninstall.cmd` takes them away).

Facts behind this plan are in `v2-concepts.md`; hook sites come from the decompile (`decomp/game.c`, register
machine C, one `fn_<rva>` per function).

## Crates

| crate | what |
|---|---|
| `base` | larp.log, guards (a failure of ours never takes the game down), poison-proof locks, import hooks, stubs that name what is missing (with their arguments and caller), COM objects, the PC's D3D12 device, the game window |
| `runtime` | the game runtime's services (the PC's own `xgameruntime.dll`), the console drives, the window |
| `memory` | `xmem.dll`; graphics memory, memory windows, physical pages |
| `graphics` | the console's D3D12 over PC D3D12; ray tracing builds; the FidelityFX loader |
| `storage` | DirectStorage (`XCRDAPI.dll`) |
| `input` | GameInput: gamepad, keyboard, mouse |
| `network` | offline Winsock, WinHTTP and libHttpClient |
| `audio`, `movies`, `textures` | to come (below) |
| `larp` | the DLL: starts the crates, exports their functions, stubs and forwarders |

## Static checks

Nothing waits for a game run to be found wrong if it can be checked before:
- every console method we write is checked when `graphics` builds against the GDK's signature of it (argument
  count, register class of each argument, result, struct results through the caller's pointer):
  `crates/graphics/signatures.txt`, made by `tools/gen_function_tables.py` from `d3d12_xs.h`;
- unit tests pin every console object layout the header's inline code reads (device flags at +0x18, list putter,
  CPU state, PSO shadow, blob fields, queue type), root signature reading and user data packing, formats, ranges;
- GPU tests (`memory/tests`) check that CPU writes to graphics memory and physical pages are what the GPU reads
  at the same address;
- `tools/check_exports.py` lists, per Xbox library, which imports are ours and which still stubs;
- the decompile settles calling conventions (struct results take the caller's pointer first: checked at the
  game's `GetCustomHeapProperties` call).

## Memory

- CPU memory is Windows memory.
- Committed graphics memory is a `GPU_UPLOAD` heap (video memory the CPU writes over Resizable BAR; system
  memory the GPU reads if the card refuses), and the address the game gets is the heap's own mapping: the CPU
  pointer and the GPU address are one value, as on the console.
- The GPU reaches every console address through memory windows: 4 GiB reserved buffers whose 64 KiB tiles map
  to the heaps (compiled programs: window `va >> 32` is the raw view at heap index `va >> 32`).
- Physical pages are tiles of video memory heaps; mapping them maps window tiles. The address ranges the game
  maps pages into are reserved without CPU access; our own writes (DirectStorage, movies) reach pages through
  `memory::resolve`.
- Checked on the 5060 Ti: GPU_UPLOAD, UPLOAD and system heaps map into 4 GiB reserved windows; heaps opened
  from existing CPU memory do not (cross-adapter heaps take no tile mappings).

## Graphics

- Objects carry the console's function tables (generated) and the fields the header inlines. The device's
  out-of-line flag and the lists' null put pointers send every inlined call to our tables.
- Resources: buffers are console memory (their address); textures are PC textures, their console address kept
  so data written there can be brought in.
- Descriptor heaps: an address range below 4 GiB with the console's descriptor sizes (32, 16, 112, 128); each
  resource slot has two PC views (texture SRV or buffer raw view; texture UAV or buffer CBV).
- Pipelines come from the pack `larp-build` made; missing ones are built and added. Graphics pipelines have one
  root-constant block per stage (vertex, mesh, pixel), compute one: the console gives each stage its own user
  data. **This and the texture-UAV heap base (`abi::UAV_INDEX`) change compiled programs and root signatures: the
  pack must be rebuilt (`larp-build`).**
- User data is packed as the console's driver packs it (driver dwords, then each parameter the stage sees, then
  the heap addresses).
- Synchronisation: the game's barriers become global barriers; textures keep the game's layouts.
- Texture data written into console memory is brought into the PC textures on the GPU before the next lists
  run, once per burst of writes: linear layouts copied straight from the memory windows, tiled ones detiled by
  `shaders/detile.hlsl`, the rest (3D tiling, tiny elements) read on the CPU.
- Indirect work whose records change root arguments goes through `shaders/indirect.hlsl`, which writes each
  command's per-stage words and a PC record that a PC command signature executes.
- Rectangle lists: their pipelines get a geometry program (made from the vertex program's outputs at build time,
  kept in the pack) that adds each rectangle's fourth corner.
- Present: a flip-model swap chain on the game window at the game's plane size; frame events paced on it.
- Ray tracing: empty structures (rays miss) until DXR structures are built from the same inputs.
- Upscaling: FidelityFX answers "no provider" (the game upscales itself) until DLSS/FSR run on the game's own
  inputs: colour, depth, **motion vectors** and jitter from the FidelityFX dispatch descriptions (DLSS SDK in
  `Project Leonida V2/third_party/DLSS`).

## Input

- GameInput: three devices always connected: the gamepad (XInput controllers merged, keys mapped), the
  keyboard (keys held), the mouse (raw input counts, buttons, wheel, read on a thread of ours).
- The mouse aims through the right stick (velocity from raw counts, `LARP_MOUSE_SENSITIVITY`), the cursor is
  held in the window while it has the focus, the wheel steps the d-pad.
- **Keyboard and mouse glyphs**: the game's prompts come from one Xbox icon set (`platform_xbsx.input_icons.
  Main_Button_%d`, formatted at game+0x2a52f6e); the console data has no key art. Plan: find the icon atlas
  texture (`LARP_DUMP_TEXTURES=1`), then draw key labels into its button cells while the keyboard or mouse was
  used last.

## Network

Offline: name lookups fail, no sockets, no HTTP sessions, libHttpClient calls fail as with no network. Every
attempt is logged.

## Audio

- Opus voices decode through `xapu` (libopus); the DSP's convolution reverb runs on the CPU (uniformly
  partitioned overlap-save; the impulse responses' partition packing is inferred from their length and logged).

## Still to write

- Keyboard glyphs (above), DLSS/FSR on the game's motion vectors, DXR structures for ray tracing.
- Console descriptor bytes in heap memory (for programs that read descriptor words themselves).
