# LarpEngine memory and streaming spec

As of 2026-12-11. The plan for running the game in a fraction of today's memory without losing any quality, built only on the game's own shaders and data.

## 1. Ground rules

1. **Absolute max quality.** Nothing lossy: no mip bias, no texture or detail caps, no lowered game settings, no lossy recompression. Residency schemes may delay a tile or mip by a frame while it streams in; they never hold less detail than was drawn.
2. **The game's own shaders draw every pixel.** We translate them. Additions are bookkeeping that does not change what a shader computes (use marks, LOD marks, sampler feedback, address lookups).
3. **Exact or checked.** Every cache, shortcut and trick has a check against the slow path, and the slow path stays as a fallback behind a switch.
4. **Hard limits.** No decryption of any kind. Everything derived from game files stays under `out/`. Nothing is written into the game folder.
5. **The PC stays safe.** Every run has the memory guard on. Runs never overlap. Builds never take over the whole CPU.

## 2. Background

### 2.1 Xbox vs PC

| | Xbox Series X | This PC |
|---|---|---|
| Memory | one 16 GB pool (13.5 GB for the game), shared by CPU and GPU at the same addresses | 64 GB RAM for the CPU, 16 GB VRAM for the GPU, PCIe 5.0 x8 (~32 GB/s) between them |
| Bandwidth | 560 GB/s | VRAM 448 GB/s; PCIe 15–30x slower than VRAM |
| Who places memory | the game, by raw address | the driver, by object |
| Texture layout | Xbox tiled + BCPack | PC layout, BCn |
| Commit | n/a | RAM, page-file-backed sections and every GPU allocation count against a 75 GB limit |

### 2.2 How the runtime works today

The game is a compiled Xbox binary. It allocates raw graphics memory, writes GPU data with plain stores, gives shaders raw 64-bit addresses, keeps textures as bytes in Xbox layout and maps physical pages at several addresses. So we emulate unified memory:

- **Arena:** 96 GiB reserved at the game's addresses. CPU copy (private, lazily committed) plus VRAM copy (256 MiB reserved windows backed by 64 KiB tiles from 64 MiB heaps).
- **Flush and read-back:** CPU writes are found by write watch and copied up each frame. GPU writes are read back when the CPU needs them.
- **Streaming pool:** physical pages are 64 KiB page-file sections (SEC_RESERVE, committed on first touch), viewed at every address the game maps them. Pages get VRAM only when the GPU reads them as memory.
- **Texture mirror:** textures are decoded from descriptors into D3D12 textures. Streamed ones are deferred until a shader marks their slot.

## 3. Measured facts

| Fact | Source |
|---|---|
| All GPU objects (upload, readback, default buffers, heaps, textures, L0 buffers) count toward the process's own commit; reserved buffers cost nothing | `cargo run -p gpu --example commit_probe` |
| Committed textures cost 64 KiB minimum: a 256x256 BC7 texture with mips is 85 KiB of data, 128 KiB committed, 88 KiB placed at 4 KiB alignment | `feature_probe` |
| Card: tiled resources tier 4, sampler feedback tier 0.9, relaxed format casting yes, enhanced barriers yes, GPU upload heaps (Resizable BAR) yes, shader model 6.9, standard swizzle no | `feature_probe` |
| 57 `.ttpf` packs, 62 GB, all `RDS5` chunk table + stored `ETPF` index, 357,115 textures | dump scan |
| `ETPF` entry (16 bytes): word0 bits 0–13 width−1, 14–27 height−1, 28–31 unknown (6 seen); word1 low 4 bits mip count, upper bits format and more; word2 bits 0–19 first 4 KiB page of the data; word3 unknown (often 0) | `peds_loose.ttpf`, 6,204 entries, pages strictly increasing |
| The game's streaming reads line up with index entries (the ped read past the end is the last entry) | play33 |
| Deferring streamed textures: 17,144 → 1,093 live textures, 8.6 → 1.6 GB, no spill | play39 vs play40 |
| A ~20 GB commit jump at the same point of loading every run, in none of: our private bytes, other processes, kernel pools, page tables, locked pages, shared commit | play41–47 |
| Lazy VRAM for the game's graphics memory hung play42 (3 threads spinning, no frames) | play42 |

## 4. Target: one copy of everything

| Data | Lives in | Copies |
|---|---|---|
| Textures | PC textures from the converted cache, only the mips and tiles in view | 1 |
| Render targets, GPU-only buffers | VRAM | 1 |
| CPU-written GPU data | RAM, cached in VRAM while the GPU uses it | 1 |
| Streamed read-only data | file-backed pages (no commit) | 1 |
| CPU-only data | RAM | 1 |

## 5. Components

### A. Commit-free streaming pool

All physical pages become views of **one** sparse, temporary file on E:, at offset `page × 64 KiB`, instead of 110,000 page-file sections.

- File: `out/cache/pool-backing.bin`, `FILE_ATTRIBUTE_TEMPORARY | FILE_FLAG_DELETE_ON_CLOSE`, made sparse, so untouched ranges take no disk and read as zero.
- File-backed views are not charged to commit, so this removes the pool from the limit that stopped every run.
- Aliasing is unchanged: every view of a page maps the same file offset.
- No first-touch commit: file views are always backed, which also retires the first-touch race class of bugs.
- Write tracking stays as today: read-only protection plus the fault handler.
- Switch: `LARP_POOL_FILE=0` keeps page-file sections.

### B. Pack-backed pages (later, for data beyond textures)

Unpacked images of read-only archives under `out/packimg/`. Streamed pages are read-only views of them, copied privately only when written. Clean pages cost neither commit nor disk writes: Windows drops and re-reads them. For textures, D replaces this. For meshes, it depends on `levels.rpf` being readable without decryption.

### C. `tex-build`: offline texture conversion

A tool like `shader-build`. It reads the 57 packs read-only and writes `out/texcache/`.

1. **Index:** parse `RDS5` and `ETPF`. An entry's data runs from its first page to the next entry's first page (the last entry to the unpacked end).
2. **Unpack:** decompress the entry's chunks (stored, zlib, BCPack to BCn) exactly as our DirectStorage does.
3. **Describe:** format, tiling mode, array/cube/3D, mips, taken from the `ETPF` fields. These must be reverse-engineered from the code that turns an entry into a descriptor (search for the `ETPF` magic 0x46505445).
4. **Convert:** detile with `gpu::tiling` into D3D12 subresources.
5. **Check:** re-tile and compare with the source bytes. Anything that does not round-trip exactly is marked "old path" with the reason.
6. **Dedupe:** identical outputs are stored once. A texture whose every block is identical becomes a tiled resource whose tiles all map one physical tile: same size, same texels, one tile of memory, so shaders that read its dimensions see no change.
7. **Store:** per pack a cache file, GDeflate-compressed entries (DirectStorage codec), plus an index: (pack, entry) → D3D12 description, subresource footprints, source hash (xxh3-128), dedupe target.

Runs at normal priority with cores left free, and is asked for before it runs.

### D. Textures from the cache at runtime

1. **Stream map:** our DirectStorage sees each read (pack, packed offset, destination). The chunk table gives the unpacked range, and the index gives the entry. Destination ranges → (pack, entry), dropped at the pager's releases.
2. **Prefetch:** at stream time the cached texture starts loading at once, so it is usually ready by the first draw.
3. **Skip the copy:** a read whose bytes are wholly texture entries known to the cache is completed without writing the pool. The pages stay empty. Any other access to them (CPU fault, GPU demand) materializes the exact bytes from the pack first.
4. **Create:** when a descriptor points into a mapped range, its size, format and mips must match the entry, or the old path is used. The texture is placed in a shared heap at 4 KiB alignment, created castable to every format view (relaxed casting), and filled by DirectStorage with GPU decompression straight into VRAM. Without DirectStorage, CPU decode through our upload path.
5. **Verify mode** (`LARP_TEXCACHE=verify`): textures are made the old way and compared byte for byte with the cache. A class (format × tiling) is enabled only after zero mismatches.

### E. Residency: only what is drawn, at full detail

1. **LOD marks:** like the use marks, the prelude records per slot the finest mip level a shader asked for (`CalculateLevelOfDetail`, `InterlockedMin`). Textures load the mips from that level down. A finer request loads the finer mip next poll. Detail is never capped.
2. **Shared tile pool:** later, textures become reserved resources drawing tiles from one pool, with sampler feedback (tier 0.9) for tile granularity and LRU eviction. The pool grows instead of dropping detail.

### F. VRAM caches RAM (software GPU MMU)

The truth of the game's graphics memory lives in RAM. VRAM caches the pages the GPU uses.

- Page table in VRAM: one entry per 64 KiB of the game's GPU addresses (about 6 MiB).
- `MemLoad`/`MemStore` in the prelude look up the page. Resident pages are read from VRAM. Others are read from GPU-visible system memory over PCIe, and a miss bit is set.
- The runtime promotes often-missed pages and demotes idle ones.
- Coherence per page: CPU-owned (VRAM copy invalidated on CPU writes via write watch) or GPU-owned (CPU access faults and reads back that page only).
- Removes the per-frame "copy CPU writes up" and the whole-range read-backs.

**First step, built 2026-12-13 (window hand-over, no shader change):**

- Each 256 MiB window of the arena's write-watched part is its own reservation, so a window can be wrapped whole as a D3D12 heap (`OpenExistingHeapFromAddress` needs an allocation base and all of it committed; write-watched memory works, and the GPU's writes are not reported by write watch: `crates/gpu/examples/watched_heap_probe.rs`, `inner_heap_probe.rs`).
- A window found written in at least 100 of the last 128 flushes, at 64 KiB a flush or more, is handed to the GPU: its VRAM's GPU-written pages come into its memory, it is committed whole, a buffer placed on the heap becomes the window shaders index, and its VRAM goes back (`Arena::promote`, `crates/gpu/examples/promote_probe.rs`). From then on CPU and GPU share it: no upload, no read-back. It is still scanned, so the texture and descriptor mirrors follow the CPU's writes there.
- The console's CPU-written memory types (write-combined, cacheable, command buffers) are placed from the top of the write-watched part down, apart from GPU data, so the windows that go hot hold little else.
- At most `LARP_PROMOTE_MAX` windows (12, 3 GiB committed and locked), only with 8 GiB of machine commit to spare. The frame report says which windows are shared and which others are hottest.
- **Off by default (`LARP_PROMOTE=1` turns it on).** play141: 12 windows went over while loading; per-frame copies fell from ~250 MB to under 1 MB, but those windows held vertex and instance data the GPU reads heavily, so GPU time per frame rose from ~0.3 s to ~5 s (PCIe reads). "Written every flush" does not mean "read lightly by the GPU": the next step needs GPU read counts per window (or the per-page VRAM cache) before anything is shared.
- Next: scan shared windows only where textures and descriptors lie; then the per-page table proper (VRAM caching hot read-mostly pages, the rest read in place).

### G. Ray tracing with the game's own shaders

The game traverses XDXR BVH4 trees in its own shaders. Today we write empty trees, so every ray misses.

- Build XDXR trees exactly as the GDK describes (`third_party/gdkx-docs/features/graphics/newfeatures/raytracing/rt-xdxr.md`): CPU SAH BVH4 for static geometry, refits on the GPU for skinned geometry.
- Cache static trees in `out/bvhcache/` keyed by a geometry hash.
- Check with a CPU traversal against brute-force intersection on recorded rays.

### H. The rest of the game

| Part | On disk | Plan |
|---|---|---|
| World geometry (`levels.rpf`) | 76 GB | A covers its pool pages. Vertex and index buffers loaded straight into VRAM once `levels.rpf` is known to be readable without decryption. Dedupe. |
| Audio (`audio.rpf`) | 28.5 GB | Kept compressed. APU heaps (~0.9 GB) zero-page reclaimed. |
| Animation, navmesh | 4.4, 6.7 GB | CPU data: zero pages, dedupe. |
| Movies | 8.8 GB | Our Bink player; nothing to do. |
| Shaders and pipelines | 0.4 GB | Done. Extend the pipeline library to graphics pipelines. |
| Game CPU heaps | ~2.2 GB | Zero-page reclaim. |
| Our runtime | ~1.8–2 GB | Trim tables (descriptor cache: 1.28 million entries). |

### I. Safety nets

- Residency priorities: `SetResidencyPriority` on our heaps, so cold memory is demoted before hot.
- Zero pages: untouched-since-scan pages that are all zero are decommitted. The fault handler gives zeros back.
- Experiments: GPU BCPack decoder, page dedupe (KSM-style), VRAM swap to NVMe, heaps from file mappings, 2 MiB pages.

## 6. Verification and switches

| Check | Gate |
|---|---|
| Round trip | every converted texture re-tiles to its exact source bytes |
| Verify run | zero mismatches per class before that class is enabled |
| Runtime cross-check | descriptor fields equal index fields, else old path |
| Source hash | cache used only while source bytes match |
| Materialize on access | empty pages read exact bytes on any unexpected access |
| Memory guard | every run; logs commit breakdown every 30 s |

Switches (default first): `LARP_POOL_FILE=1|0`, `LARP_TEXCACHE=on|verify|off`, `LARP_LOD_MARKS=1|0`, `LARP_LAZY_MAIN_VRAM=0|1`, `LARP_MAKE_ALL_TEXTURES=0|1`, `LARP_KEEP_UNUSED=0|1`.

## 7. Phases

| Phase | Work | Done when |
|---|---|---|
| 1 | A (file-backed pool); placed small textures and relaxed casting | commit outside the process stays flat; loading runs past 5 minutes |
| 2 | C report → cache → verify run → D | zero mismatches; texture RAM and CPU time near zero |
| 3 | E1 LOD marks, then E2 tile pool | VRAM for textures ≈ what is drawn |
| 4 | G XDXR builder | ray-traced shadows visible; traversal checks pass |
| 5 | F VRAM caches RAM | game-memory VRAM ≈ working set; no hang |
| 6 | H, I | per-part numbers in the memory report |

## 8. Open problems

- The ~20 GB commit jump that no category holds. A may change it. Next probe: tile mappings and many sections in `commit_probe`.
- The play42 hang with lazy VRAM. Junk-size fills (now refused) are the suspect.
- `ETPF` fields still unknown: format code, tiling mode, word0 bits 28–31, word3.
- Whether the game ever reads texture pixel bytes with the CPU (materialize-on-access covers it).
- DirectStorage for Windows needs `dstorage.dll` and `dstoragecore.dll` next to the runner (Microsoft's NuGet package, not game files).
- Disk: a full texture cache may be 70–120 GB; E: has 630 GB free.

## 9. Rejected

Mip bias, neural texture compression, any lossy step, lowering settings, reset-on-release as first built (applied a frame late), page cache v1 (stale VRAM copies), lazy VRAM v1 (hang).
