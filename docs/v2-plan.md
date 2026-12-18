# LarpEngine v2: the plan

A rewrite from scratch, from the concepts in `v2-concepts.md`. No v1 code is
ported. The v1 tree stays untouched, as a reference to read and to compare
results against, until v2 replaces it.

Location: a new Cargo workspace at `E:\LarpEngine2`, with its own `out/`.
The host executable keeps the name `larp-run.exe` (the NVIDIA shader-heap
profile is per exe name).

## Shape

Each crate has one job and one way of doing it.

| crate | job | replaces in v1 |
|---|---|---|
| `image` | maps the PE, binds imports (trap for unknowns), sets up TLS (slot 0 for the game), places detours that check entry bytes, runs the exception handler (CLZERO, faults) | xbox-loader (pe, tls, detour) |
| `system` | the Xbox system libraries: runtime APIs and task queues, users, saves, input, network off, file sandbox, clock, console type, thread placement | gdk, launcher (offline, sink, console, placement) |
| `memory` | the memory classes (§6 of the concepts): allocator, resource and pager hooks decide the class; physical pages are sections with a view at every address; upload ranges are GPU-visible system memory at the title's address; card and stream ranges are VRAM | gpu arena/lazy/evict/trap/gpuonly, xmem, pages, pcmem |
| `rdna` | decodes RDNA2 (tables generated from AMD's XML, RDNA1 fallback), every operand form (SDWA, DPP, literals), CFG, uniformity | rdna, rdna-gen |
| `oracle` | a slow, exact RDNA2 interpreter on the CPU (wave64 and wave32), used only in tests | new |
| `pcc` | lift → IR → optimise → DXIL, emitted straight from the IR (no HLSL text in the path; HLSL kept only as a readable dump), plus binding plans | pcc, xlate, dxil hlsl front end |
| `dxil` | LLVM 3.7 bitcode, DXBC container, signatures, signing | dxil (writer) |
| `gfx` | the console D3D12: objects and function tables, command lists recorded as commands, batches per frame, binding plans evaluated per draw, descriptors, resources from the game's own create calls, XG layouts, detiling on the GPU, rect lists, indirect | d3d12x, gpu textures/samplers/images |
| `pipelines` | the recorded pipeline list, the blob pack, prepare before play | pipelist, pso, gpu::pipelines |
| `stream` | DirectStorage (zlib-rs, a handle per worker, 16 MiB pieces), texture packs, BCPack | dstorage, bcpack |
| `audio`, `movie` | Opus through libopus, xapu/chad/AcpHal; Bink 2 playback | apu, movie, bink |
| `host` | `larp-run.exe` + `larp.dll`, settings box, memory guard, capture, logs | launcher, larp |

## Threads

- **The game's threads** record commands and return. They never run GPU
  work under a lock.
- **One submission thread** owns the PC device's queues: it turns recorded
  lists into PC command lists and submits them. The game's fences and
  presents are signalled from there.
- **Pipelines and streaming have their own workers.** No worker shares a lock
  with the submission thread on a hot path.

## Milestones

Each milestone ends with an offline test that passes and an in-game check
written down. Nothing starts before the one before it holds.

1. **Boot to the start screen.**
   - `image`, `system`, `memory` and a `gfx` that accepts every call, keeps
     fences and presents, and draws nothing.
   - Recorded along the way:
     - the pipeline list;
     - the deserialized (exposed) compute programs;
     - one frame capture of the title screen's command lists and memory.
   - Check: it reaches the start screen and exits cleanly; commit is logged
     and stays flat while idle.
2. **Every shader, offline.**
   - `rdna`, `oracle`, `pcc`, `dxil` for compute, pixel, vertex, mesh, and
     the ES+GS pairs.
   - Check: the census compiles and validates every program; the oracle and
     pcc agree on captured inputs for a sample of every stage.
3. **Every pipeline, before play.**
   - `pipelines` prepares the whole list into the pack.
   - Check: a second prepare compiles nothing, and starting the game builds
     nothing.
4. **Title screen and loading art drawn.**
   - Check: a replay of the captures matches the reference pictures draw by
     draw, then the same live.
5. **The first world frame drawn.**
   - Streaming, textures from packs, culling through aliased physical pages.
   - Check: replay against a reference, then live.
6. **Speed.**
   - Frame time in the world under 33 ms: the memory classes keep the CPU
     side near zero, so the GPU is the budget.
   - Check: frame time and commit logged over a 10-minute run.

## What is decided

- pcc only, with DXIL emitted from the IR. No translator and no DXC.
- No environment switches beyond paths, settings and diagnostics.
- No memory scans (write watch, traps) and no CPU copies of GPU memory.
- Pipelines never compile during play.
- Big files are only ever read in pieces.

## Open, to settle by measurement in milestone 1

- Whether the game reads any upload or static GPU memory back on the CPU.
- Whether streamed textures are resources (placed in pool heaps) or only
  descriptors over pool memory.
- How small the upload class can be kept: in-place GPU reads of system
  memory were slower than copies for busy 256 MiB windows in v1.
