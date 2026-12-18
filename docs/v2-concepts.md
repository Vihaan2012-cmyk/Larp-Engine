# LarpEngine v2: the concepts

What the first tree established about the game and the PC, kept as facts and
rules for a rewrite from scratch. No code is carried: only what is known.

Each fact is marked: **verified** (checked against the game or the hardware),
**measured** (a number from a run), or **open** (believed, not proven).
Offsets are RVAs in build 1.0.2.1 (`game_scarlett_master.exe`); re-check
before relying on one.

---

## 1. What went wrong in v1 (the reasons for the rewrite)

1. **Unified memory emulated by copying and scanning.** Every GPU allocation
   kept a CPU copy, and before each batch the runtime searched for CPU writes
   (write watch, write traps) and uploaded them. Costs: 75-285 ms a frame in
   flushes, 20-30 GB of commit, and correctness hazards:
   - pages holding both CPU-written and GPU-written bytes were uploaded whole,
     wiping GPU results (the exposure record, play167-174);
   - writes made mid-frame were found a frame late;
   - read-backs of junk-sized ranges committed ~20 GB.
2. **Physical pages copied instead of aliased.** The console maps one page at
   several addresses. v1 kept copies in sync ("copy mode"). The meshlet and
   instance data never reached the GPU, so culling drew nothing and the
   G-buffer was empty. Real aliasing (sections and views) fixed it (play324).
   Earlier visual conclusions drawn without views ("sane lighting") were made
   on an empty scene.
3. **Two shader paths.** The translator (lane-mask emulation, xlate) and pcc
   ran side by side with fallbacks between them. Every bug had two places to
   live, and fixes for one broke the other.
4. **Pipelines built during play.** They were compiled on first draw or in a
   background queue while the game ran, so builds competed with the game for
   the CPU. Pipelines built ahead were also kept alive, about 10 GB of driver
   memory.
5. **Textures inferred from memory.** Textures were made by decoding every
   descriptor word found in memory. That produced phantom buffers (float bits
   read as addresses), parked or deferred textures, wake marks and refills: a
   whole subsystem guessing at what the game had already said through its
   resource creation calls.
6. **Switches instead of decisions.** More than 60 `LARP_*` switches, each
   doubling the paths. Defaults drifted from what was tested.
7. **Stacked, untested changes.** Several changes went into each run, so a
   regression could not be traced to its cause. The only "test" was the game
   itself, whose intro does not replay the same way twice (it follows
   real-time audio and video).
8. **One lock held for the whole frame.** The game's present ran every held
   submission on the game's thread under the runtime lock. About 45% of the
   render thread was spent waiting.
9. **Single huge file reads.** Three bugchecks (0x1A, subtype 0x78a, in
   `MmHardFaultBytesRequired` via `NtReadFile`/`CcCopyReadEx`) on this
   Insider build.

## 2. Rules for v2 (from the above)

- **One path for each job.** pcc is the only shader path. Memory classes are
  the only memory model. No fallbacks.
- **Decided in code, not switches.** Environment variables are limited to
  paths, the settings box's settings and a few diagnostics (capture, trace a
  pipeline, memory map).
- **Know, don't infer.** Resources, memory classes and texture layouts come
  from the game's own calls (resource creation, allocator, pager, XG). Memory
  is never scanned to guess what it holds.
- **Everything built before play.** Every shader and every pipeline is built
  and kept as a blob before the game starts. The game never waits on a
  compile, and nothing compiles under contention.
- **Testable without the game.** Every part has an offline test. Graphics is
  tested by replaying captured frames, draw by draw, against a reference.
- **One change at a time,** with its result written down.
- **No single read of a big file.** Read it in pieces or map it.
- **Every hook keeps `GetLastError`**: capture it right after the real call
  and restore it before returning (a lost 997 stalled boot for ten runs).

---

## 3. The machine

- **GPU** (verified): RTX 5060 Ti, 16 GB. SM 6.7, wave32 only, Resizable BAR
  (GPU upload heaps usable as raw UAVs). About 3.5 GB of the card is in use by
  other programs at idle.
- **CPU and memory** (measured): 32 threads. Commit limit ~75 GB, of which
  other programs hold 32-43 GB at start.
- **Windows charges commit for every byte of GPU memory**, VRAM and
  GPU-visible system memory alike, and it does not appear in the process's
  private bytes.
- **NVIDIA driver shader heap** (verified): 512 MiB per process by default.
  When it is full the device is removed (0x887A0005). The DRS setting
  0x001ABC0F raises it, per executable name, so the host must keep a fixed
  exe name.
- **NVIDIA driver compile time** (measured):
  - it follows basic-block count, not instruction count;
  - it scales about 4× across threads at most;
  - big pixel pipelines take 7-10 s each; a full prepare of 85,264 pipelines
    took 842 s, CPU-bound in the driver.
- **NVIDIA driver bug** (verified): an integer clamped to [-1, 1] (med3 or
  min/max, or `sign()` of a value whose range it knows) fails
  `CreateComputePipelineState` with E_OUTOFMEMORY. Use a shift form instead.
- **This Windows build (29716) bugchecks on one huge cached ReadFile.**

## 4. The executable and the system it expects

- Ordinary x86-64 PE (GDK) that runs natively once mapped. Its imports are
  Windows API sets, which resolve to Windows, plus Xbox libraries, which we
  serve:
  - xmem, d3d12_xs, xg_xs, xcrdapi (DirectStorage);
  - GameInput, xapu, chad, AcpHal (audio);
  - xgameruntime (through `QueryApiImpl`), Bink2Scarlett;
  - amd_fidelityfx_loader_xbox, XboxBvhBuilder.

  Bind an unresolved import to a trap that names it.
- **TLS** (verified): the exe assumes TLS index 0 (`gs:[0x58]` then
  `[vector]`, with no index).
  - The game takes slot 0; the host's TLS moves (its `_tls_index` is
    rewritten).
  - Our vectors need ntdll's 16-byte header (length, previous) in front of
    the entries.
  - New threads get blocks from a host TLS callback. After Windows loads a
    library with TLS, our vectors must be put back.
- **CPU instructions**: the game uses CLZERO (AMD only); emulate it in the
  exception handler. Soft asserts are `int3`.
- **Allocation hooks**: the exe exports `__XMemAllocationHooks__` (alloc
  +0x4deb420, free +0x4e38ec0). Runtime allocations go through it, because
  the game checks heap addresses.
- **Console type**: read from
  `HKLM\Software\Microsoft\Windows NT\CurrentVersion\OEM\ConsoleMode`
  (0x60 Series S, 0x64 Series X).
  - A missing key reads as PC, which every test treats as Series X: 4K,
    `.xbx` tunables, 24 GiB GPU address reservations.
  - Series X is the default; Series S is a profile.
- **Network**: offline. `WSAStartup` must succeed, otherwise the game hits an
  `int3`. Everything else fails as "no network". Durable (add-on) licences
  answer "not owned".
- **Files**:
  - `G:` is the game folder; `D:` and `T:` are a sandbox.
  - A file opened for writing is copied into the sandbox first.
  - Settings live in `D:\LocalStorage\settings\settings.xml`.
- **Clock**: the game treats a long gap between frames as a cut. It drops
  TAA history and resets exposure.
  - The game's clock runs real time between presents, but pauses at most N ms
    past the last present.
  - After 3 s with no present it runs again, because boot waits with timed
    waits and a frozen clock deadlocks it.
- **Threads**: the game places threads by console core numbers
  (`SetThreadGroupAffinity`). On hybrid CPUs, place them on performance cores.
- **Game fixes**:
  - `peds_loose.ttpf` is read 64 KiB past its unpacked end (at 0x1869d000).
    Cut reads at the end and zero the tail: chunk counter +0x51d2460, request
    builder +0x4ffd520.
  - The title watchdog is at +0x2215c35 / +0x23cf683.
  - The UI render-target pool check is at +0x247af2d.
- **Render scale**: a mode 1-15 through the setter at +0x5eb77a0; 0 is
  native.

## 5. Memory: how the console's works

- **One physical memory.** CPU and GPU addresses are the same.
- **Descriptor tables are 32-bit pointers** (44,690 of 45,106 table uses), so
  descriptor heaps must sit below 4 GiB. Reserve the GPU range early (from
  0x1000_0000) before anything takes the low addresses.
- **GPU address space**: the game asks for 24 GiB (Series X).
- **GPU allocator** (verified by decompile): game+0x2474690
  `(flags, kind, size, align)`.
  - `kind <= 1` goes to allocator table group 0, slot 2 (the GPU heap);
    anything else goes to slot 0.
  - Both paths reach the engine's allocate at game+0x4fac3c0. The table is at
    game+0xaad45b0.
  - Its only callers are buffer create (game+0x6dc20) and resource create
    (game+0x193de10: `CreatePlacedResourceX1`, `CreateCommittedResource3`).
  - The buffer object: +0x18 CPU pointer, +0x20 resource, +0x38 GPU address;
    its initial data is memcpy'd at create.
  - XMemAlloc is not used for GPU memory.
- **When GPU memory is allocated** (measured, play256): about 7.4k
  allocations, all at load, none per frame.
  - About 1.26 GB is written once by the CPU (textures, static buffers).
  - About 0.88 GB is written occasionally (a 229 MB structure, 5 sparse
    ~100 MB blocks).
  - A handful of 128 KiB buffers are written every frame.
- **Physical pages**:
  - `XMemAllocatePhysicalPages` numbers must go in steps of 16: the game
    rounds them down to 64 KiB units.
  - `XMemFreePhysicalPages` takes `(count, pages)`.
  - Pages are mapped at several addresses at once:
    - the streaming pager maps each pool page into a CPU window (A) and a GPU
      window (B), each 24 GiB, and maps different pages at the same offset in
      A and B;
    - the title maps pages at fixed GPU addresses in the main region: meshlets
      and instances at 0x85500000 (+0x6400000), descriptors at 0x80a00000.
  - `CopyPageMappingsX` shares pages; it does not copy them (it runs before
    the data streams in).
  - **These must be real aliases.** A page is one section, with a view at
    every address (verified: copies broke culling and loading art).
- **Pager**:
  - It releases a single chunk at game+0x4f8eb60 `(addr, size, is_physical)`
    and a whole map at game+0x4f8ea40 `(manager, map)`.
  - The window bases and size are at game+0x9e1dac0 (A), +0x9e1dac8 (size)
    and +0x9e1dad0 (B).
  - A streamed resource is final once placed: the store's place function ends
    with one call on its map (24-byte chunks
    `{source, destination, size}` from +16).
  - Releases must take effect at once. Applied a frame late, they wiped
    reused chunks.
- **Who touches streamed pages** (measured, play378): game code touched 0 of
  44.6k DirectStorage-filled pages after the fill. Streamed data is GPU data:
  it can live in VRAM only, as long as our own reads go there too.
- **Engine CPU memory** comes from the host heap or VirtualAlloc and is
  plain RAM.

## 6. Memory: the PC model for v2

Each range gets one class from what the game says about it (allocator kind
and caller, resource type and flags, xmem type, pager). The class decides
where the range lives:

| class | what | where | sync |
|---|---|---|---|
| cpu | engine CPU memory | RAM | none |
| upload | memory the CPU writes for the GPU each frame or often | GPU-visible system memory at the title's address (the GPU reads it in place) | none |
| static | written once at load (initial data, XG layouts), then only read | VRAM, uploaded at known events (create, first write) | event-driven, no scans |
| card | render targets, depth, UAV resources, GPU-written buffers | VRAM only | none |
| stream | pager pages (DirectStorage) | VRAM; DirectStorage writes go straight to it | CPU reads copy back on demand |

Facts this rests on:
- **D3D12 can wrap our own memory as a heap at a chosen address**
  (`OpenExistingHeapFromAddress`), so the GPU reads system memory in place:
  no copy and no scan. This was slower than copies for *busy* 256 MiB
  windows over PCIe (play141). Keep upload ranges small and truly per-frame.
- **Mixed pages** (CPU and GPU bytes in one page) exist. The class must come
  from the owner, never from "was this page written".
- **Do not give the GPU a copy of a range it already holds**, and do not
  read back into ranges no CPU reads.
- **Cap memory operations.** Junk descriptors asked for GB-sized fills and
  copies; cap them, and never make read-back buffers that large.
- **Textures must be placed**, in pooled heaps: 64 MiB heaps, 4 KiB packing
  for small ones. Committed textures cost about 2 ms each and leaked
  write-combined memory (play262).
- **Open (needs checking before building):**
  - whether the game ever reads back upload or static memory on the CPU
    (Map of GPU resources, CPU readback buffers such as
    `CpuReadBackShaderResourceBuffer` at fn_1adc2c0);
  - the ~15 GB of write-combined memory with no known owner late in v1
    runs;
  - whether streamed textures are created as resources (placed into pool
    heaps, `RegisterPagePoolX` at fn_1e6c110), or exist only as descriptors
    over pool memory.

## 7. Graphics: the console D3D12

- **Imports**: d3d12_xs exports only `D3D12XboxCreateDevice`,
  `D3D12ConfigureVirtualMemoryX` and `D3D12SerializeVersionedRootSignature`.
  Everything else goes through objects whose first field is a function table
  (`*_Function_Table` in `d3d12_xs.h`). Unimplemented slots trap by name.
- **No PM4 parsing needed**: header-inlined command-list code writes packets
  only while `m_Putter.m_pCurrent` is below its limits. Null limits send
  every call through the table.
- **Descriptors are written straight into heap memory**, by us and by inline
  code. Sizes: CBV/SRV/UAV 32 bytes (buffer views 16), sampler 16, RTV 112,
  DSV 128. Inline `CreateConstantBufferView` writes the V# itself (stride in
  qword0 bits 48+, 0x0002403C in word 3).
- **Heap size**: heaps hold up to 1,245,184 descriptors, but NVIDIA allows
  1,000,000 per D3D12 heap. Title slots must map to D3D12 slots.
- **Descriptor churn**: the game rewrites 41k-87k descriptor slots a frame
  (rings). Views with identical words can share a D3D12 slot, except views
  with a UAV.
- **Tables reach about 8 KiB.** Some tables live outside any heap, in
  per-frame rings (the Bink movie draw, the loading art).
- **Pipeline streams** number subobjects differently from the PC: AS 23,
  MS 24; Xbox-only 25-29; DEPTH_STENCIL2 and RASTERIZER1/2 at 100-102. Parse
  them; never pass them through.
- **Root signatures** may carry console flags 0x01000000 and 0x02000000
  (root data through memory, for ray tracing). The PC rejects them.
- **Root data contract** (census of every program):
  - user SGPRs s0-s3 (compute) or s0-s7 (graphics) are reserved and read as
    0; root parameters start at s4 or s8;
  - merged NGG and mesh stages get system values in s0-s7;
  - a stage-visible parameter is packed for that stage alone (open).
- **Deserialized pipelines** (verified):
  - At boot the game calls `DeserializeComputePipelineStateX` about 1,100+
    times, with programs from a cache in title memory, not from
    `shaders.rpf`. The compute packet is 7 dwords.
  - **These "exposed" programs are the ones the game runs.** Collect them
    once and build them like the rest.
- **Pipeline creation**: about 60,000 graphics pipelines before the menu and
  about 23,500 before the world, the same every run. The game never says
  which it will draw with. Record the list once (deduplicated by content: a
  padding bug inflated it to 2 million) and build all of it before play.
- **Queues**: the game uses its compute queue (about 20 submissions and
  700-900 dispatches a frame in the world).
- **Batching**: held submissions batched per frame were a large win (1.8 to
  2.9 fps); timer-driven small batches each paid a full sync.
- **ExecuteIndirect**: convert the argument buffers on the GPU (a small
  compute pass), then run the real ExecuteIndirect. The CPU never waits.
- **Formats and views**:
  - typed UAV atomics on R32_FLOAT images need R32_UINT views;
  - R9G9B9E5 is written through R32_UINT and read as RGB9E5: one castable
    texture;
  - DSV `READ_ONLY_STENCIL` on D32_FLOAT is invalid; drop the flag when there
    is no stencil.
- **Rectangle lists** (the console's full-screen and sprite primitive):
  topology 17 at draw time, 19 in pipeline state. Three vertices; the fourth
  is implied (the right-angle corner is found, and the missing vertex is the
  other two minus it, attributes included). The title screen's final
  composite is one. The fix in v1 was not verified.
- **Exposure readback**: 1x1 and 5x1 RGBA32F images are copied to buffers
  every frame. Do this on the GPU, never through the CPU.
- **XG (`xg_xs.dll`)**: the layout is ours to choose.
  - Linear means rows padded to 256 bytes and levels 512-aligned, so a level
    copies straight into a D3D12 texture.
  - A requested swizzle mode gets that mode's layout.
  - Data on disk (texture packs) is already swizzled, so detiling is needed
    anyway.
- **BVH (`XboxBvhBuilder`)**: structures in the console's XDXR format
  (version 2403). An empty structure, where every ray misses, is a valid
  default.
- **FidelityFX**: the same API as AMD's PC DLL. If it is absent, "no
  provider", and the game keeps its own upscaler.

## 8. Textures and samplers (formats)

- **Image descriptor** (GFX10 `SQ_IMG_RSRC`, 8 dwords): address, size,
  format, levels, layers, swizzle mode, component selects. Field positions
  come from Mesa's `sid.h`.
  - **Console format 132** is R9G9B9E5.
  - **Junk image descriptors exist**: D1/D2 images with odd slice counts,
    mip counts past the size, sizes over the device limit. Clamp them or
    refuse them.
- **Buffer descriptor** (V#, 4 dwords): word 3 bits 28-29 are `OOB_SELECT`
  (0 structured + offset, 1 structured, 2 disabled, 3 raw). Ignoring it made
  raw buffers with a stride read zeros past the stride, which hung the sort
  shaders.
- **Sampler descriptor**: 4 dwords (GFX10 `SQ_IMG_SAMP`).
  - About 35% of programs build some sampler from constants in registers
    (26 distinct descriptors game-wide).
  - Waterfall loops and SGPR spills move loaded descriptors through VGPRs.
- **Swizzle modes** (GFX10 RB+, from addrlib and Mesa):
  - an XOR of coordinate bits per address bit;
  - `_X` and `_T` modes also depend on the pipe and packer counts (assumed
    16/16, open) and on the image's pipe/bank swizzle in the address's low
    bits;
  - mip levels go smallest first, sharing a tail block;
  - 3D thick layouts were checked on 3 pack volumes;
  - MSAA is not detiled.
- **Texture packs** (`.ttpf`, RDS5):
  - **Table entries**: each is a u64. Bits 30-51 are the first unpacked 4 KiB
    page; the low 24 bits are the file offset in 256-byte units; bits 26-29
    are the packing (bit 3 zlib, low 3 bits the BCPack mode); the top 12 bits
    are padding.
  - **End entry**: the last entry is an end marker. The header's size field
    is wrong past 4 GiB.
  - **Chunk 0** starts with `ETPF`.
  - **Pack totals**: 357,115 entries, 151.4 GB unpacked.
- **BCPack**: the console's lossless packing of BC1-BC7, decoded on the CPU
  (12 or 16 interleaved rANS lanes, back references, per-format
  dictionaries). Models come from Microsoft's MIT `silicon-rans`.

## 9. Shaders: the console programs

- **Records** in `shaders.rpf` are plaintext, one after another:
  - u8 name length (including the NUL), then the name;
  - kind, stored size, id, stored size again, size;
  - raw deflate of a DXBC container.

  Only the archive's table of contents is encrypted.
- **Bitcode**: every container's bitcode is a "NOBC" placeholder, so
  translation starts from the RDNA2 machine code in the `FSSM` part.
- **FSSM program record** (verified):
  - All stages:
    - +0x14 bits 23:16 hold the user SGPR count;
    - bit 5 marks wave32;
    - +0x50 holds the VGPR count (bits 0-9) and the SGPR count (bits 20-27).
  - Compute:
    - +0x78 holds `COMPUTE_PGM_RSRC2`;
    - +0x7C holds numthreads.
  - Pixel:
    - word 94 is the input count;
    - words 30.. are 8-byte inputs (attribute at byte 3, parameter slot at
      byte 6);
    - word 98 is `SPI_PS_INPUT_ADDR`.
- **ISA**: the Xbox GPU keeps RDNA1 opcodes (`v_mad_f32`, `v_mac_f32`).
  Generate the tables from AMD's RDNA2 XML, with RDNA1 as a fallback.
- **SDWA S1 bit**: with S1 set, an SDWA src1 is a scalar register, not the
  VGPR of the same number. Ignoring it created endless loops in 1,262
  programs (verified).
- **Wave32 compares** write one SGPR. Writing s[n+1] too clobbers live
  registers.
- **Vertex shaders**:
  - 788 start with `s_swappc_b64 s[4:5], s[4:5]`, a fetch subroutine built
    at run time and not part of the program;
  - input signature register r lands in v[4+4r..7+4r];
  - v0 is the vertex id and v3 the instance id.
- **Export target 13** (POS1) carries SV_ClipDistance0, or CullDistance0;
  clip components come first.
- **Mesh shaders** (all 128-thread NGG fast launch):
  - v5 is the thread's index in the whole dispatch: `gid.x*128 + gi`. Each
    program starts with `v_readfirstlane s0, v5; s_lshr s?, s0, 7`, which
    gives the group's meshlet.
- **Compute group-info register**: the wave index goes in bits 20+ (wave32)
  or bits 6-11 (wave64, `& 0xFC0`).
- **Long jumps**: `s_getpc; s_add/s_sub lit; s_addc/s_subb; s_setpc` are
  static edges, not data.
- **Geometry stages**: 195 ES programs end in an `s_setpc` tail into a GS
  program (an ES+GS pair to merge). There are no hull, domain or
  amplification shaders.
- **POPS**: pixel shaders wait on `POPS_EXITING_WAVE_ID` (special 239) and
  end with `s_sendmsg 7`.

## 10. Shaders: compiling them for the PC (pcc concepts)

- **Bindings are static** (census):
  - 99.9% of 2.87M resource accesses have a fixed binding: a chain of loads
    at constant offsets from user registers;
  - 98.6% of programs are fully bound;
  - the rest index a fixed table at run time (bindless) or are truly dynamic
    (looked up by descriptor address at run time).

  So the runtime evaluates a binding plan per draw and passes heap indices,
  and the shader reads typed resources: no descriptor decoding in shaders.
- **Lane masks become control flow**:
  - exec guards turn into per-thread `if`s;
  - barriers are hoisted out of guards;
  - wave-level operations run once, by the first active lane;
  - scalar live-outs are taken from the first active lane;
  - census: plain per-thread code covers all but about 0.5% of programs.
- **Wave64 on a wave32 GPU** (per-half model):
  - each console half runs as its own wave32, which is correct for 96% of
    programs;
  - the remaining cross-half operations (readlane of a named lane, votes
    around barriers, reductions ending in `readlane 63`) join through group
    memory and barriers at single points;
  - **after `s_bcnt1` of a mask, `exec = 1` means the first lane of each
    half** (getting this wrong halved stream compaction).
- **Implicit-derivative sampling** (Sample, GET_LOD) must run on all quad
  lanes: unpredicated into temps, then a predicated move (verified; it fixed
  the black UI).
- **Pixel inputs**: declare every input as float4.
  - D3D12 refuses a pipeline whose pixel shader reads more channels than the
    previous stage writes (0x80070057);
  - mesh→pixel needs exact channel masks per parameter, and every parameter
    read must be present;
  - a missing input reads as 0 on the console;
  - signature register packing must agree between separately compiled
    stages (DXC packs by declaration order).
- **Mesh output limit**: 32 KiB of vertex+primitive output. About 2% of mesh
  programs exceed it with float4 parameters at 128 vertices, so shrink to the
  written channels when needed.
- **Driver-friendly output**:
  - few basic blocks (branch-free helpers, if-conversion);
  - no 64-bit division (it doubled pixel pipeline time; use shifts);
  - no [-1, 1] clamps;
  - structured control flow: a 13,890-case dispatch switch took the driver
    29 min.
- **No DXC in the build path.** It cannot keep up: ~49k thread-seconds, and
  giants took more than 15 min each. Write DXIL directly (LLVM 3.7 bitcode
  plus a DXBC container, signed). SSA construction, i1 boolean webs and
  trivial φ removal shrink the output to DXC -O3 size or smaller.
- **Determinism**: fixed-seed hash maps, so builds are byte-identical and
  caches hit.
- **Loop limits only hide bugs.** v1's endless loops were translation bugs
  (SDWA). Keep a guard only as a TDR safety net, and report every hit.
- **Coverage** (v1 pcc, compile-only):
  - compute: 2,296 of 2,680;
  - pixel: 11,355 of 12,037;
  - vertex: 2,059 of 2,118;
  - mesh: 7,949 of 8,291.

## 11. Pipelines

- **Key** a pipeline by its programs' bytes plus its state. Keep the compiled
  blob, not the live pipeline: 10 GB of driver memory otherwise.
- **One pack file** of records `{tag, key, length, checksum, bytes}`. Index it
  by reading the headers only.
- **Prepare** builds the whole recorded list before play. The game starts only
  when it is done. A second prepare compiles nothing.
  - The driver keeps each program it compiled, so a vertex or mesh program's
    first pipeline (its leader) pays for it and the rest of its group take
    milliseconds. Leaders go biggest first; the others wait for their
    leader (side by side, each would compile the program again).
  - Programs are known by their instructions (a nop's tag bits ignored), so
    19,051 containers are 12,637 programs.
  - One fixed adapter (most video memory): pipelines are keyed by it, and the
    two NVIDIA cards here swap as the default.
  - 16 threads is the driver's best (24 is no faster); giants take 5-9 s
    alone, 35-55 s side by side. A cold build of all pipelines takes ~32 min;
    the 1,344 wave32 boot compute programs are most of the compute part.
  - Mesh programs (all 128 threads) cost the driver many times more as
    128-thread groups. A group whose halves share no memory runs as one warp
    of 32 threads looping over the console's four halves (8-16x cheaper);
    whole-wave reads the halves need from each other are carried from the
    lower half's round in per-thread group memory. 6,500 of 6,685 qualify;
    the rest (ballots used as data, too many reads) loop over the two console
    waves as 64 threads.
  - Constant buffers are D3D constant buffer views and other buffers raw
    views (`emit::views`): the per-dword range checks were most of the
    driver's cost on constant reads. Containers are signed with our own
    digest (`dxil::digest`); `emit-census` still validates every program.
  - NVIDIA's pipeline blobs are encrypted and checksummed: only the driver
    can make them.
- **During play**, only blobs are loaded (cached PSO creation is fast). A
  pipeline missing from the list is the only thing built at run time, and it
  gets logged.

## 12. I/O, streaming, audio, movies, input

- **DirectStorage** (`xcrdapi`):
  - requests complete as they are queued (status, fences and events set at
    once);
  - zlib (RFC 1950) through zlib-rs: CPU inflate was half the streaming time;
  - each worker needs its own file handle (duplicated handles share one file
    object and serialise);
  - reads are capped at 16 MiB pieces;
  - request errors are per queue.
- **Audio**: banks are AWC; codec byte 0x0B is Opus, 48 kHz, with standard
  libopus.
  - The game hands Opus packets to xapu (`DecodeOpus`: 256 streams, 640-byte
    packets, 7680-byte outputs, 20 ms per command; layouts from `xapu.h`, packed
    to 4).
  - chad (XDsp) does convolution reverb in a frequency-domain partition
    layout that is not decoded yet (silent tail).
  - The mix goes out through WASAPI.
- **Movies (Bink 2)**:
  - the game drives 23 imports;
  - `BINKFRAMEBUFFERS` is 0x108 bytes (three sets of five planes);
  - frames go into the game's mapped textures, planar 8-bit;
  - audio is selected by track id;
  - the clock follows the audio.

  The pure-Rust decoder matches the game's DLL arithmetic (IDCT, deblock,
  smoothing).
- **Input**: GameInput v0 layouts; one pad merging XInput with keyboard and
  mouse.
  - Mouse look is added to the camera's turn block after the game's look
    function (heading +0x00, pitch +0x04, zoom +0x30/+0x34, freshness
    +0x8C/+0x90/+0x94).
- **Saves**: `XGameSave` maps to folders and files; a write goes to a
  temporary file, then a rename.
- **Runtime APIs** (`QueryApiImpl`) are interfaces looked up by GUID, with
  slots 0-2 IUnknown.
  - Task queues have work and completion ports and dispatch modes.
  - An `XAsyncBlock` provider sees Begin, DoWork, GetResult, Cancel and
    Cleanup.

## 13. Boot sequence (for checking progress)

1. Runtime start (the task queue is core 073b7dcb slot 12).
2. `WSAStartup`, DirectStorage, DXGI, frame events, window.
3. About 30 BVH-builder DXIL pipelines.
4. About 1,100 deserialized compute pipelines.
5. Movie (start screen background).
6. Legal sign-off state machine (sub_023a5d20).
7. First-run settings (`settings_menu`).
8. Title screen (menu 0x5926d505), save check, licences.
9. World load (peds, DSP, BVH builds).
10. Loading art (Scaleform: a flat grey 36 background, BC7 art in pool
    pages).
11. World.

A grey screen after boot is the idle screen waiting for A.

## 14. Testing concepts

- **Frame capture**: one frame's command lists, bound descriptors, pipeline
  states and the memory they read, saved to disk. Every drawn target is
  saved as PNG.
- **Replay**: the capture is drawn offline without the game, draw by draw,
  and each target is compared after each draw. A wrong draw is named, not
  guessed at.
- **Reference pictures**: for the first screens (title, loading art, first
  world frame), checked once by eye. Cutscenes are not reproducible, so
  compare away from them, or by replay only.
- **Shader checks**:
  - every program compiles and validates offline;
  - small known programs run on the GPU with known outputs;
  - a slow, exact RDNA2 interpreter on the CPU (wave64 and wave32, lane
    masks as the hardware does) serves as the oracle for pcc on captured
    memory, independent of pcc's lifting.
- **Memory checks**: a scripted sequence of allocations, writes, GPU reads
  and releases, run against a model of what each byte must hold.
- **Runs**: the memory guard is always on. One run at a time. Commit, VRAM
  and frame time are logged every few seconds.
