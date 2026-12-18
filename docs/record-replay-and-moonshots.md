# Frame record and replay, and the moonshots

Part 1 is a build spec for the one idea that speeds up everything else:
capturing frames of the game and replaying them offline. Part 2 lists
extremely risky ideas that could pay off enormously, with what each needs and
how it fails.

---

# Part 1: Frame record and replay (`larp-capture`, `larp-replay`)

## 1. Why

Today every bug costs a game run: 3 to 10 minutes to reach the point, one
look at a log, guess, rebuild, run again. The black loading screen, the scene
pipelines and the GPU loss each took several runs. With a replay, a frame
that shows a bug is captured once, then studied, changed and rerun in
seconds, with no game process, no boot and no autopilot.

## 2. What a capture holds

A capture is everything our runtime (`d3d12x`) consumes to produce one or
more frames, at the boundary where the console's API meets our code. Nothing
from the game's files is stored beyond what the frame itself used, and
captures stay under `out/captures/` (never shared, never in the repo).

| Part | Content | Source |
|---|---|---|
| Header | runner version, shader-set hash, console model, resolution, frame range | runtime |
| Calls | every `d3d12x` entry point in order: name, arguments, return value, thread, timestamp | shims in `d3d12x` |
| Command lists | each console command list as recorded (our `Runner` input), plus `ExecuteCommandLists` order | `exec.rs` |
| Objects | pipeline parts (program containers, packets, state), command signatures, heaps, resources and their descriptions | `pso.rs`, `resources.rs` |
| Memory, initial | the GPU memory the frame reads, as it was when the frame began: arena pages and pool pages, in 4 KiB pages, deduplicated by hash | `gpu::arena`, `xbox_loader::pages` |
| Memory, deltas | CPU writes between submissions (the flush's dirty pages, with contents) | the flush |
| Fences | signal and wait values, so replay keeps the same order | runtime |
| Results | per frame: the swap-chain image, and optional read-backs of chosen resources, to diff replays against | capture end |

Format: a directory per capture. `calls.bin` is a length-prefixed stream of
records (a tag, then fields, little-endian). `pages/` holds content-addressed
pages compressed with zstd (`xx/<hash>.zst`), so a texture used by every frame
is stored once. `index.json` is the header and a table of contents.

## 3. Recording

- Switch: `LARP_CAPTURE=<first frame>[:<frames>]`, or a hotkey
  (`LARP_CAPTURE_KEY=F11`) that captures the next N frames on demand.
- At the first captured frame: the pages the frame touches. Untouched memory
  stays out of the capture; anything the replay finds missing is reported
  by address.
- Pages touched are learned from what the runtime already knows:
  descriptors (images and buffers by address and size), root views, indirect
  argument ranges, copy sources, and the use marks. A conservative pass also
  takes every page the frame's flush made dirty.
- Cost while recording: the frames slow down (disk writes). Only during
  capture; the switch off costs one branch per call.
- Size estimate: a loading-screen frame is about 0.5 to 2 GB uncompressed
  (textures dominate), roughly 200 to 800 MB after zstd and dedupe.

## 4. Replay

`larp-replay <capture> [--frames a..b] [--loop N] [--debug] [--dump <res>]
[--shaders <dir>] [--compare <capture or image>]`

1. Create the device (`gpu::Gpu`), arena and texture mirror exactly as the
   runner does, from the header.
2. Load the initial pages into the arena (CPU copy and VRAM) and the pool.
3. Re-create objects through the same `d3d12x` code paths (no special replay
   variants): pipelines, signatures, heaps.
4. Feed the recorded calls in order. Memory deltas are applied at their
   recorded points; fences are honoured.
5. Present into an off-screen target; save it as PNG; optionally show it in a
   window.

Because replay drives the real runtime code, every fix is tested exactly as
the game would exercise it.

## 5. Tools on top

- **Diff:** replay with two shader sets or two runner builds and compare
  frames pixel by pixel (the bounds-check A/B becomes a minute's work).
- **Bisect:** binary search over the frame's dispatches and draws, skipping
  half, to find the one that turns a target black.
- **Resource inspector:** dump any texture or buffer at any point in the
  frame (`--dump 0x149f380000@after:dispatch:812`).
- **Timing:** per-dispatch and per-draw GPU timestamps, giving a real profile
  of where frame time goes, with our overhead separated from the game's.
- **Debug layer and GPU-based validation** on in replay only (too slow for
  the game, fine for one frame).
- **Regression suite:** a folder of captures replayed after every change,
  frames compared with the last good images. This catches what unit tests
  cannot.

## 6. Build order

| Step | Work | Done when |
|---|---|---|
| 1 | Call and command list recording (no memory yet) | a capture's call stream decodes |
| 2 | Page capture: initial snapshot plus deltas, content-addressed | the sizes estimated above hold |
| 3 | Replay skeleton: device, arena, objects, calls; off-screen present | a loading-screen frame replays and matches its screenshot |
| 4 | Diff and dump tools | the old-vs-new bounds A/B shows the difference |
| 5 | Bisect and timing | the frame's slowest 20 dispatches are listed |
| 6 | Regression folder in CI-style script | 5 captures replay clean after a change |

Risks: frames that depend on state from before the capture (fixed by the
conservative page pass and by reporting missing pages); nondeterminism
(timestamps, thread order: calls are replayed in one recorded order); size.

---

# Part 2: Moonshots

Each idea is high risk, high complexity and high reward. For each: what,
why it could be enormous, what it needs, and how it most likely fails.

## M1. A GPU-resident RDNA2 interpreter (the "uber-shader")

**What:** one huge compute shader that *interprets* console machine code on
the GPU: fetch, decode and execute RDNA2 instructions per lane, with the
console's registers in GPU memory and wave semantics done in groupshared
memory. Any program runs immediately, with no translation and no pipeline
compile. Hot programs are translated (and specialised) in the background and
swapped in.

**Why huge:** zero compile stutter, zero build time for first runs, and
exactness by construction (one interpreter to get right instead of 25,000
translations).

**Needs:** an interpreter for the RDNA2 instructions the game uses (a few
hundred), indirect jumps by table, and an indirection so draws and dispatches
call the interpreter with "program address + state". Graphics stages need
an interpreted vertex/mesh stage feeding a native rasterizer.

**Fails by:** speed (an interpreter on a GPU may be 20x to 100x slower:
acceptable for rare shaders and first frames, not for hot ones), and register
pressure.

## M2. The console's command processor on the GPU (work graphs)

**What:** instead of the CPU translating every console command list each
frame, upload the console's raw command buffers and let the GPU parse them,
using D3D12 work graphs (Shader Model 6.8+; this card does 6.9) to launch
the draws and dispatches they describe.

**Why huge:** our biggest CPU cost per frame (recording, binding,
translating) mostly disappears; frame rate stops being bound by our runtime.

**Needs:** a GPU-side decoder of the console's packets, work-graph nodes for
dispatch and draw, root data written by the GPU, and the pipeline lookup done
on the GPU (pipelines identified by index).

**Fails by:** work graphs are young (driver bugs), graphics nodes in work
graphs are still limited, and debugging a GPU-side command processor is
brutal (record and replay, Part 1, is a prerequisite).

## M3. Ray tracing traversal lifting

**What:** recognise, in the game's machine code, the loop that walks its
XDXR BVH, and replace it with an inline ray query (`RayQuery`) against a DXR
acceleration structure built from the same geometry. Add Shader Execution
Reordering and Opacity Micromaps through NVAPI.

**Why huge:** the game's real ray-traced lighting and shadows on NVIDIA's RT
cores, faster than the console.

**Needs:** a loop recogniser at the machine-code level (pattern plus
symbolic check of what the loop computes), a mapping from the game's
geometry records to DXR geometry, and a ray-payload translation back into
the game's registers.

**Fails by:** the traversal code having variants (several loop shapes), the
mapping of hit results being subtly different (wrong closest hit), and BVH
build cost per frame for animated geometry.

## M4. Zero-copy memory with hot-page promotion

**What:** the game's CPU-written GPU memory lives in host memory D3D12 wraps
with `OpenExistingHeapFromAddress`; the GPU reads it over PCIe directly. A
per-page counter (written by the shaders' memory helpers) finds hot pages;
those are promoted to VRAM copies, kept coherent by write watch.

**Why huge:** the per-frame flush (scan and copy of tens of MB) mostly
vanishes; memory use drops (one copy).

**Needs:** a per-page indirection in the shaders' memory helpers (one table
read per access), a promotion and demotion thread, and coherence rules (the
page is either CPU-owned or GPU-owned at a time).

**Fails by:** PCIe latency on pages read heavily before promotion (frame
spikes), the table read costing more than it saves, and the heap API's
alignment rules versus the game's allocations.

## M5. Specialisation by recorded values, fully automatic

**What:** record, per pipeline, the values that are constant in practice
(descriptor words, strides, formats, root constants, uniform branches), and
compile a specialised variant with them folded in, guarded by one check that
falls back to the general version.

**Why huge:** hot shaders shrink to close to what a native compiler would
make: faster frames, much faster driver compiles.

**Fails by:** values that are constant in one area and not another (guard
misses thrash), and variant counts exploding (needs a cap and an LRU).

## M6. Equality saturation over the translated program

**What:** feed each translated program through an e-graph (the `egg`
library) with rewrite rules for the emulated mask, exec, carry and address
algebra, and extract the cheapest equivalent before emitting DXIL.

**Why huge:** the bulk of our shaders is exactly this algebra; a large cut
in DXIL size, so driver compile time and GPU time both drop.

**Fails by:** e-graph blow-up on 100,000-instruction programs (needs
per-block saturation with limits), and rule bugs that silently change results
(the shader oracle below is the safety net).

## M7. The shader oracle (a reference RDNA2 executor)

**What:** a CPU implementation of RDNA2 semantics, run on recorded dispatch
inputs, compared against our translated shader's results.

**Why huge:** every translation bug becomes findable without the game:
thousands of shaders checked automatically.

**Fails by:** the effort of an exact reference (texture sampling and
filtering, atomics, LDS ordering); partial coverage is still very valuable.

## M8. Frame memoisation: never compute the same thing twice

**What:** for every dispatch and draw, know exactly what it reads (memory
ranges, textures, constants) and writes. Hash its inputs; if they are
identical to the last time the same work ran, skip it and keep last time's
outputs. Static shadow cascades, sky and lighting look-up tables, culling of
things that did not move, and whole passes on a paused or still camera become
free.

**Parity and speed:** outputs are bit-identical by construction (only exact
repeats are skipped), and every skipped pass is GPU time saved.

**Needs:** read and write sets per dispatch (from descriptors, root views and
the translated programs' own memory accesses, recorded by the prelude), fast
GPU-side hashing of input ranges, and output ranges kept alive between frames.

**Fails by:** inputs read through computed addresses we cannot bound (those
passes are never skipped), and hashing costing more than the work it saves on
small dispatches (a size threshold).

## M9. Frame re-scheduling: the console's parallelism, rebuilt

**What:** take each recorded frame's dependency graph (which pass reads what
another wrote) and re-schedule it for the PC GPU: run independent compute on
an async compute queue alongside graphics (the console overlaps heavily),
drop barriers no dependency needs, and merge passes that share render
targets.

**Parity and speed:** the same work in the same dependency order, so the same
image; frame time drops by the overlap won (often 10 to 30% in engines built
for async compute).

**Needs:** exact read and write sets (shared with M8), a scheduler that keeps
every true dependency, and two-queue submission with fences.

**Fails by:** a missed dependency becoming a race (flicker, garbage for a
frame). Replay (Part 1) is how every schedule gets checked before it ships.

## M10. Native wave and half-precision execution

**What:** the console runs 64-lane waves and packed 16-bit maths. Today we
emulate lanes with masks and do most maths in 32 bits. Translate wave
operations to NVIDIA's native warp intrinsics (vote, shuffle, match, through
NVAPI or Shader Model 6.x) with a 64-lane wave spread over two warps, and
packed 16-bit maths to native `half2`.

**Parity and speed:** packed 16-bit maths rounded as on the console (closer
than doing it in 32 bits), and wave operations at hardware speed instead of
through shared memory. Big shader-size cuts as well.

**Needs:** wave-uniformity analysis, a two-warp scheme for 64-lane operations
(reductions, ballots, lane reads across the halves), and checks with the
oracle (M7).

**Fails by:** reductions summed in a different order giving tiny float
differences (the oracle measures them), and cross-warp exchanges costing more
than expected in shaders full of them.

## M11. Vendor-exact texture and maths behaviour (the parity extreme)

**What:** AMD and NVIDIA differ in small, visible ways: how many bits of
precision bilinear filtering weights use, how BC1 and BC3 interpolate their
colours, anisotropic filtering patterns, `rcp`, `rsq` and `sin` precision,
denormals, and how derivatives work in helper lanes. For the surfaces where
it shows (UI, skies, gradients, film grain, dithering), reproduce AMD's
behaviour in the translated shader: filtering done in the shader with AMD's
weight precision, BC decoded with AMD's rounding, and maths functions with
AMD's error.

**Parity:** banding, dithering, sky gradients and UI edges that match the
console pixel for pixel. Speed: a cost, so applied only where measured to
differ.

**Needs:** a measured table of AMD behaviours (from the spec where public,
from the oracle where not), per-texture and per-shader switches, and replay
diffs against console reference frames.

**Fails by:** in-shader filtering being slow on large textures, and finding
console reference images to compare against without a console.

## M12. Sampler-feedback streaming the way the console does it

**What:** the game uses tiled textures and its own streaming decisions.
Back those textures with D3D12 reserved (tiled) resources, record what the
GPU actually sampled with hardware sampler feedback, and stream tiles from
the converted texture cache straight into place, on the GPU, through
DirectStorage.

**Parity:** the exact detail the game asked for, never lower. Speed and
memory: VRAM holds only the tiles in view; no whole-texture copies.

**Needs:** tile mappings driven by the game's page tables, sampler-feedback
maps per texture, GPU decompression of the cache (BCPack on the GPU), and a
tile pool with eviction.

**Fails by:** pop-in when the tile pool or the disk falls behind, and
sampler feedback being per-mip-region coarse (more tiles loaded than drawn).

## M13. A superoptimiser for the hottest shaders

**What:** for the 50 shaders that take most GPU time (from replay timing),
search offline for the fastest DXIL that computes exactly the same results:
random rewrites (STOKE-style), each candidate checked against the oracle on
recorded inputs and, where possible, proven equal with an SMT solver (Z3).

**Parity and speed:** exact results by proof or exhaustive test, at speeds no
general translator reaches.

**Fails by:** searches taking days per shader, and proofs failing on loops
(those keep the tested-only status).

## M14. Proof of translation (translation validation)

**What:** for every translated shader, prove with an SMT solver that each
basic block computes what the RDNA2 instructions would, under the console's
float rules. Bugs like the bounds check become proof failures at build time.

**Parity:** a guarantee, not a hope. Speed: nothing directly; it is what makes
M6, M10 and M13 safe to do aggressively.

**Fails by:** solver time on huge blocks (split and cap), and float
semantics needing careful modelling.

## Suggested order

Part 1 first (it is the tool every other item needs). Then the shader track:
M7 (oracle), M10 and M5/M6 (smaller, native shaders), with M14 as the proof
behind them. Then the frame track: M8 (memoisation) and M9 (re-scheduling),
which share read and write sets. Then M4 and M12 (memory and streaming), M3
(ray tracing) and M11 (vendor-exact parity). M1, M2 and M13 are the long
shots once replay exists to debug them. Nothing here needs a kernel driver.
