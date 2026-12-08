# One memory, as on the console

The plan for the layer's memory: the title's memory treated as the one
memory it is on the console, the GPU given the title's bytes where they lie
whenever that costs less than a copy, and a copy kept only where a PC's two
memories make one necessary. The core is `crates/victory-umem`; the runtime
counts by it (`VICTORY_UMEM=shadow`) and, with `VICTORY_UMEM=place`, places
by what it learned.

Every step below is behind a switch that is off by default, and none is made
the default before a run on real hardware has measured it. This was written
without a PC to run the title on.

## Command-list uploads shared from allocation

In `VICTORY_UMEM=place`, a new low-address command-list upload arena can be
registered as one D3D12 buffer before the title receives its first block.
CPU writes and GPU reads use the same system-memory pages. Existing arenas
keep their addresses, and command lists retain their blocks through execution
under synchronous submission. The engine limits these process-lifetime shared
arenas to 64 MiB in total and checks remaining in-place capacity at admission.
If the device is unavailable, the driver refuses the import, or submissions can
outlive recycled blocks, the engine uses ordinary upload registration.

For a Windows comparison, select **Wait for GPU submissions** in Advanced
before starting the memory learning run. Older launchers can use
`VICTORY_LATE_WAIT=0` under **Extra engine switches**. Keep the same save and
route for the apply run. Search the apply session log for `shared_arena_bytes`
to see the cumulative capacity successfully bound. A fallback entry includes
its reason. Compare peak process memory and frame intervals across runs. Arena
capacity describes the allocation and cannot by itself quantify RAM saved.

### Upload feed check

`VICTORY_UPLOAD_FEED_CHECK=1` follows the first ordinary 4 MiB command-list
upload arena. It records allocation generations in the existing 64 KiB
blocks, remembers generations when command lists declare refreshes, and
checks them when those lists are sent. It also records declared GPU writes.
At release and reuse it compares the last observed use against the normal
submission completion watermark. Whole view declarations can include bytes
the shader never touches, so a conflicting block is a lead for investigation.

The check compares CPU shadow staging with the existing explicit write
notices as a coverage estimate. A notice credits its overlapping bytes once.
It also snapshots the contents of upload allocations at title command-list
close, on the recording thread even when translation runs in the background.
Explicit CPU write notices refresh the affected snapshot bytes. Allocation
reuse and declared GPU writes invalidate those ranges. The check compares
actual shadow staging bytes with the latest snapshot. The extra snapshot
storage is capped at 4 MiB, and discarded history is reported.

`snapshot_matching_bytes` and `snapshot_mismatched_bytes` count bytes covered
by a snapshot. `snapshot_first_mismatch_offset` is relative to the arena.
`snapshot_unknown_bytes` includes bytes outside captured ranges, such as
allocation padding. These counters describe observed CPU
staging. Shader-discovered raw reads and actual PCIe transfers need separate
coverage. Refresh time sums the sampled calls across threads. The existing
shadow path supplies live GPU data during this check.

### Live upload feed trial

`VICTORY_UPLOAD_FEED=1` keeps the diagnostics and uses a close-time snapshot
for eligible refresh ranges of the selected arenas. The producer takes a
fresh write-watch observation before capturing bytes. Submission asks the
watch again before using a range and checks the allocation generation,
coverage, and completion watermark. Explicit CPU and GPU write notices,
release, and reuse invalidate the seal. Partial ranges without coverage
and shadows that can preserve GPU stores use the ordinary refresh path.
Each selected arena can request device-local backing below the usual size
floor on 8 GiB cards. The existing VRAM budget and card-buffer controls
still apply.

The feed stages immutable bytes into the existing shader-facing shadow's
upload buffer. Existing dirty-range coalescing and D3D12 submission fences
order the copies and retire their backing. The live switch starts with one
4 MiB arena. `VICTORY_UPLOAD_FEED_ARENAS=4` raises the snapshot cap to 16 MiB.
Per-arena locks, snapshots, and generation records keep unrelated uploads
independent even when command lists are joined. The check-only run still
selects one arena. Unqualified refreshes skip the extra write-watch query.
The session log includes `arenas`, `snapshot_capacity_bytes`,
`live_staged_bytes`, `live_staged_ranges`, and `live_fallback_ranges`.
Fallback ranges count attempted live staging. The log sums `lists_with_reads`
over the selected arenas.
The run comparator reports both close-time snapshot and submission-time
refresh cost. Compare those with the frame meter, uploaded bytes, and the
picture. The extra watch at close and dense uploads within dirty spans can
offset the saved diff work.

## Large graphics buffer trial

`VICTORY_UMEM_LARGE_BUFFERS=1` enables an independent trial in
`VICTORY_UMEM=place` with synchronous submission. The trial can share one
128–256 MiB title buffer below 4 GiB when its range is 64 KiB aligned and
backed by committed, consecutive pages of one section. This targets the
large buffer documented in the game's 32-bit graphics heap. The engine opens
exactly the buffer's range through an independent view. On remap the buffer
is removed from future lookups, and GPU references keep the old heap alive.
The independent view stays mapped for the process, so the trial allows only
one successful binding. Driver refusal or an ineligible mapping leaves the
normal placement path available.

On the Windows test PC, keep **Series S**, **Use less memory** on, and
**Renderer patches** off. Select **Unified memory → Learn and apply**.
Keep **Wait for GPU submissions** on for both runs. Use **Record a play test**
twice from the same save on the same route. Leave **Share a large graphics
buffer** off for the first run and turn it on for the second. The separate memory
learning and apply tools also enable renderer patches, which can place
this buffer through their existing path.

Save both reports and compare them with `cargo xtask compare-runs`. The
`UMEM large title buffer shared` line records a successful trial.
`UMEM buffer backing` reports live and peak backing sizes for title buffers,
windows, exact views, raw-address buffers, and command uploads.
`UMEM placement refusals` reports cumulative requested bytes by reason.
The backing counters track buffer sizes and can include overlapping title
ranges. Compare process peak commit and p95 present interval to measure the
effect on the full run.

## Adaptive cache retention and shader address preparation

- **Adaptive memory cache** (`VICTORY_UMEM_RESIDENCY=1`) works with **Use less memory**. The renderer
  records which title windows and exact views were used in distinct seconds.
  It prefers colder eligible copies when trimming the host cache. On a
  discrete GPU it begins trimming unused GPU-backed windows at 90% of the
  Windows local memory budget and aims for 85%. Live references and the
  existing minimum idle time still protect buffers. The log records selected
  GPU buffer bytes under `UMEM local video memory cache trim`.
- **Prepare shader memory early** (`VICTORY_UMEM_PREFETCH=1`) prepares additional 64 KiB pages before
  publishing the shader address directory for read-only shaders. It uses
  explicitly sized buffer descriptors and checks their bounds. It checks at
  most 16 additional pages per view and 64 per frame. It can reuse existing
  buffers or spare arena pages, with a 32 MiB cumulative cap on additional
  arena page assignments. The ordinary mapping path handles remaining
  requests. The `UMEM shader address preparation` log records checks,
  newly prepared pages, and fault notes.

To compare, use the same save and route with **Use less memory** on and the
same graphics settings. Record a run with both switches off. Enable one switch
at a time for two more recorded runs. Compare p95 present interval, peak
process commit, and peak local VRAM. For the shader preparation run, confirm
that the log reports prepared pages. Compare the fault counts on the
`title memory by address` lines from both runs over the same route. Scenes
without translated shaders that read memory by address may have no entries.

## Why

What the runs measured (`docs/findings.md`, `README.md`):

| | |
|---|---|
| Private memory | 40-46 GB (codec_d tree), about 30 GB (a-publier), 26-34 GiB peak commit with the residency budgets on a 32 GB PC |
| Of it, beside the title's own memory | host lists' allocators 9 GB, windows of title memory 7 GB, uploads 4 GB |
| The thread that submits the title's work | about 40 ms a frame: what sets the frame |
| The card | about 36 ms a frame, idle about 7 ms |

The title's own memory is fixed by the console it thinks it runs on (about
13.5 GB of a Series X's 16 GB; about 8 GB of a Series S's 10 GB). The rest
is the layer's, and most of it is copies: mirrors of title memory, staging
buffers, windows, each brought up to date by watching what the title writes
and comparing. Watching and copying is also most of the submitting thread's
time. Copies that are not made cost neither memory nor that thread's time.

## The model (`victory_umem::place`)

Three kinds of PC:

- **Unified memory** (`D3D12_FEATURE_DATA_ARCHITECTURE1::UMA`): an
  integrated GPU, for example AMD's Strix Halo (Ryzen AI Max+ 395,
  RDNA 3.5, up to 128 GB shared). One memory, as the console. Every buffer
  and linear texture is used where it lies; only textures in the console's
  tiling are converted, since a PC GPU cannot sample them.
- **Discrete without a resizable BAR**: the bus (PCIe 4.0 x16, about 32 GB/s)
  is some 30 times slower than the card's memory (an RX 7900 XTX's, about
  960 GB/s). A region the GPU reads about once a frame for each byte the CPU
  wrote (`READ_ONCE`) costs the same bus bytes read in place as copied,
  without the copy's memory and CPU work: in place. Regions shaders write,
  and ones read many times, are copied as today.
- **Discrete with a resizable BAR** (`D3D12_HEAP_TYPE_GPU_UPLOAD`): as above,
  and the most-read regions the CPU does not read back are written into the
  card's memory by the CPU itself through the BAR, while the BAR's share
  lasts: no mirror in the PC's memory and no upload command.

`victory_umem::place::cost` says what a placement moves and holds (bus bytes,
CPU copy bytes, extra PC memory, card memory). It is a model, for comparing
placements and for checking against runs; its numbers are not measurements.

The other parts of the crate are what the runtime will need for it, all safe
Rust (`#![forbid(unsafe_code)]`), tested on any host:

- `pages::PageSet`: written pages as atomic bits, marked by many threads and
  taken by one without locks or lost marks.
- `budget::Budget`: memory given out as reservations that give it back when
  dropped.
- `shared::Shared`: a value read by many threads and replaced by one, by
  reference counts (what an atomic pointer would be used for).
- `regions::RegionTable`: the title's regions by address, held by `Arc`, each
  with its written pages and a frame's counts of use; `replan` places them.

## What there is to build on

| Today | Switch | Measured |
|---|---|---|
| Constants heap (174 MB) read by the card where the title writes it | `VICTORY_PORT_CONSTANTS=1` | part of the renderer patches (57-75 ms to 45 ms) |
| Windows filled through the resizable BAR | `VICTORY_WINDOWS_BAR_MB` | a captured frame 36 ms to 32 ms of card time |
| Title memory opened as a host heap (`OpenExistingHeapFromAddress1`, `...FromFileMapping`) | `crate::inplace`, `VICTORY_INPLACE_PROBE` | probe only |
| Texture levels kept between runs | `VICTORY_TEXTURE_STORE` | about 8 ms a frame: off |
| Budgets under memory pressure | `VICTORY_RESIDENCY=1` | no out-of-memory in 135 s, 26-34 GiB peak commit |
| Host lists' allocators made afresh | `VICTORY_ALLOCATOR_TRIM` | not yet |

## Steps

Each needs the run named under it before the next. Step 1's switch is
`VICTORY_UMEM=shadow`; steps 2-4 are built as one, `VICTORY_UMEM=place`
(below), and wait for their runs.

0. **The core and a line in the log** (done). `victory_umem`, and at start
   the line "memory architecture: ... (victory_umem's plan; not applied
   yet)" saying what kind of PC the planner takes the adapter for.
   *Run:* any; check the line names the adapter's kind correctly.

1. **Shadow mode** (`VICTORY_UMEM=shadow`; built, `victory-gpu`'s `umem`).
   Every host copy of title memory is a region of a `RegionSet` (copies
   overlap, so by the copy's number); each refresh counts the range the
   submission reads and the bytes copied because the title wrote them, and
   shader writes mark it; once a second the plan places them all on the
   adapter, and every ten seconds a line ("unified memory shadow") says
   what the plan would hold and move against everything copied. Nothing
   placed. `-Memory` in `scripts/play.ps1` turns it on.
   *Run:* ten minutes in the world on each GPU kind there is (NVIDIA, AMD,
   unified if one can be had). Does the model's "PC memory beside the
   title's" match the memory map (`VICTORY_MEMORY_MAP=1`) within some 20 %?
   If not, the model is fixed first.

**Built for steps 2-4 (`VICTORY_UMEM=place`, `victory_umem::plan`):** the
plan is learned, not computed on the spot. Shadow mode notes each second
where the model puts each copy that the GPU read in that second (an idle
second says nothing), and keeps the counts in the cache folder's
`umem\plan-<adapter>.txt` for synchronous submissions and
`umem\plan-<adapter>-async.txt` for asynchronous submissions, by the copy's first byte and length: the title
makes the same regions at the same addresses run after run. With `place`
a copy whose region was counted ten seconds, one placement in four of five,
is made that way when the title first uses it: in place through
`crate::inplace::place_planned` (view memory through a view of ours, as
renderer port 1 does, but anywhere in the address space; private memory
where it lies), or through the BAR (`D3D12_HEAP_TYPE_GPU_UPLOAD`, one side,
within the adapter's share). On a discrete card shader-written regions stay
copies and none the CPU reads back goes in the BAR; on one memory everything
is in place. Title buffers go in place only with submissions waited for
(windows either way), as for `VICTORY_INPLACE=2`. The same mechanism covers
step 2 (the plan learned on a unified adapter has one file of its own) and
steps 3 and 4 (a discrete card's). *Run:* launcher choice 8: one run that
learns, one that applies, at the same place.

The learner excludes in-place title buffers under asynchronous submission.
An eligible read-only buffer can use a GPU upload heap when that heap fits the
current BAR budget. Learned BAR choices share one budget and each consumes
whole 64 KiB allocation units. A write observed in a period with zero GPU
reads can still disqualify a placement. The `unified memory actual placement`
log records live and peak bytes placed in title memory and in GPU upload heaps.

2. **In place on unified memory** (`…_UMEM=uma`, only where the
   adapter says UMA). Buffers opened where they lie instead of mirrored.
   The title's page pool is a `SEC_RESERVE` section today (xmem), which
   `OpenExistingHeapFromFileMapping` refuses; it must become `SEC_COMMIT`
   for these regions, and what that does to the commit charge measured.
   *Run:* a unified-memory PC; picture right, memory and frame times
   against step 1.

3. **Read-once buffers in place on discrete cards** (`…_UMEM=place`):
   `VICTORY_PORT_CONSTANTS` made general, the plan choosing the regions.
   *Run:* NVIDIA and AMD; frame times, the card's time for the lists that
   read them (`VICTORY_GPU_TIMING`), memory.

4. **Hot buffers in the BAR**: `VICTORY_WINDOWS_BAR_MB` made general, the
   plan choosing, with the BAR's share from the adapter's budget.
   *Run:* a PC with a resizable BAR on; the same measures.

5. **Textures ready before they are asked for**: the texture store filled
   ahead of the run instead of while playing. Open question first: whether
   the title's archives can be read outside a run (only its shaders have been
   read so far, `victory shaders`); the store's keys are the bytes the title
   puts in memory, so the files' bytes must be those or turn into them.

6. **Default on** for what the runs showed better, and the copy paths no
   placement takes any more removed.

## Low-memory cache budgets

Enable **Low-memory mode** in the launcher or set `VICTORY_LOW_MEMORY=1`.
The policy selects a pressure band based on the tighter of free physical
RAM and commit headroom. Hysteresis keeps the caches from switching budgets
on every sample. The first use of the policy samples Windows immediately,
and later calls refresh it at most four times a second. This lets active
upload admission respond to memory pressure even when there has been no
gap in GPU work for a cache sweep.

Low-memory mode also reclaims completely empty GPU texture heaps. When
local VRAM reaches 90% of its DXGI budget or the host enters critical
pressure, the tile pool returns its empty heaps. The placed-texture pool
trims to one spare heap when preallocation is enabled, so its checks for
newly created heaps stay active. Otherwise it can release all empty heaps.
The sweep reports reclaimed capacity by pool and preserves existing texture
references, mip mappings, and reuse delays.

| Pressure | Title windows and exact view copies | Texture staging | Idle snapshots | Idle upload scratch | Idle submission uploads | Speculative textures per frame | Allocator reset limit |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Normal | 1,024 MiB | 384 MiB | 128 MiB | 128 MiB | 256 MiB | 64 MiB | 128 |
| Low | 512 MiB | 192 MiB | 32 MiB | 64 MiB | 128 MiB | 32 MiB | 48 |
| Critical | 256 MiB | 64 MiB | 0 MiB | 0 MiB | 64 MiB | 16 MiB | 16 |

Title copy and staging budgets are targets. Buffers that were recently used or
are still held by a list or descriptor can keep a cache over budget. The
sweep reclaims eligible entries oldest first and logs the bytes it selected
and retained. The title copy budget includes loose windows and the separate
committed buffers used for exact views. The log reports the estimated exact
view allocation size and how much was selected for release. Empty staging
blocks still observe the pool's reuse delay
before release. Demand texture uploads keep their existing path. The game
continues to control the lifetime of its live allocations.

Bounded vertex, index, and indirect reads outside a title buffer can use a
1 MiB window when the range fits one cell. They reuse an existing covering
window when one is available. Reads that cross a small cell and descriptor
lookups use the existing grids. A later larger read can overlap a small
window, so the live RAM savings depend on the route. An explicit
`VICTORY_WINDOW_KB` controls the grids for sized reads.

If D3D12 reports `E_OUTOFMEMORY` while allocating a system-memory
upload, shared, or read-back buffer, Low-memory mode tries to release
idle upload chunks, returned submission uploads, idle snapshots, and
fully empty staging blocks. Busy pools are skipped. The engine retries
once if any pool releases memory and logs the outcome. Live resources
retain their existing references and fence ordering.
`cargo xtask compare-runs` summarizes logged recovery attempts by outcome.

Idle upload chunks count against the current cap as soon as they return to
the pool. Main command lists and state preludes recycle their allocators
at their respective resets after GPU completion. The diagnostic memory
line counts these replacements separately. An explicit positive
`VICTORY_ALLOCATOR_TRIM` is also a limit.
Set it to zero to disable allocator recycling while testing the other budgets.
The completed host list pool also sheds older entries toward 256, 192, or
128 lists as pressure rises. New returns have a reuse window of 5, 2.5, or
2 seconds, respectively. Lists that have been idle for 30 seconds expire
even below the target. The session log records released lists and their
tracked scratch capacity. Driver allocator memory is reflected in process
measurements.

Private submission upload buffers use 8 MiB allocation buckets in Low-memory
mode. The idle cap applies once the submission returns its buffer. It does
not cap the bytes needed by active submissions.

The submission thread checks active private upload bytes before preparing
another asynchronous submission. It waits for completed work at 512, 256,
or 128 MiB, according to pressure. One submission can cross the threshold
and still finish. The session log records the active and peak bytes and how
much time this wait added.

Speculative texture staging also tracks live reservations across frames.
The staging budget in the table limits newly staged speculative textures
until their list or upload worker releases the buffer. One texture larger
than the budget may proceed when the speculative pool is empty. Draws that
need a texture now and required bakes retain their existing upload path.
An explicit `VICTORY_TEXTURE_STAGE_MB` retains control of the bindless pass.

DirectStorage uses its configured staging budget to admit temporary
decode storage as well. The Low-memory estimate covers file inputs,
intermediate decode buffers, cached BCPack bytes, and the fallback buffer
for scattered output pages. The fallback is budgeted before the destination
mapping is known, so consecutive-page reads may use less than reserved.
One oversized request can run when no other request holds staging.

With `VICTORY_DSTORAGE_BACKFILL=1`, a request waiting for staging can let
up to four requests from other queues run in the space still free. It
gets the first opportunity to run once enough space becomes available.
Only queue heads are eligible, and completion status still waits for every
earlier request in that queue. This applies to the extra decode scratch
accounting in Low-memory mode as well. The five-second DirectStorage debug
summary reports `staging_backfills` alongside staging waits and peak bytes.
Set the option in **Advanced → Extra engine switches**. Keep the staging
size, cache state, and drive the same in both runs. Compare load times and
p95 frame time while traversing the same route.

CPU scratch for reading and detiling title textures uses one idle pool in
Low-memory mode, with 32, 16, or 8 MiB retained according to pressure. This
limit covers the idle pool across workers. Each caller owns its checked-out
buffer while reading, and a large buffer that does not fit is released when
the read finishes.

Read-back buffers can also give back their peak allocation. Normal, low,
and critical pressure begin considering a shrink above 192, 96, and 32 MiB,
respectively. After the idle interval for that band, the next small read-back
can replace an oversized buffer if it needs at most half the current space.
With no reads due, the synchronous sweep or the next empty relay batch can
release the allocation. The GPU copy fence and CPU merge complete before the
allocation is reused or released.

### Small GPU readbacks

In the launcher, turn on **Wait for GPU submissions** and compare
**Faster small GPU readbacks (experimental)** off and on. The equivalent
engine switches are `VICTORY_LATE_WAIT=0` and
`VICTORY_CARD_INLINE_READBACK=1`. Use the same save, route, and graphics
settings for both runs.

Eligible synchronous submissions have at most eight declared VRAM write
ranges totaling at most 256 KiB after merging adjacent ranges. The GPU
copies those exact bytes before the submission fence and the existing merge
publishes shader changes to title memory. Other submissions use the regular
compare and fetch. This can copy small ranges even when nothing changed.
Relay runs, frame capture and per-list timing use the regular path.

Look for `small GPU readbacks completed with the submission fence` in the
session log. It reports the submissions and bytes read back. Compare
median and p95 present intervals and the number of separate fetch waits.

## Physical backing ownership

**Trace shared memory** listens to the existing XMem section creation, close, view publication, and remap invalidation events. Each section lifetime gets its own ID. Two views of the same bytes resolve to that ID and byte offset. Remapping a view drops its old address association before surviving views or new backing are published. Closing a backing removes its address associations and keeps only its metadata until the highest observed submission using it has completed. The engine uses its existing contiguous completion watermark for this. Recording holds and CPU copy-back still need to be accounted for before using this model to release real resources.

The monitor considers up to 32 distinct refresh ranges and 32 declared write ranges per submission. It skips a submission sample if the mapping guard is busy. Ranges with holes, scattered backing, more than 128 constituent views, or untracked backing count as unresolved. Aliased observations count matching backing ranges at different title addresses in the same sample. The tracker caps its metadata at 8,192 section records and 262,144 views and stops sampling if it hits either limit.

The first slice covers physical XMem sections. Engine graphics heap creation in `resource::create_heap`, committed resources in `resource::create_committed`, and placed resources in `resource::create_placed` provide the next ownership hooks. Backing release follows `Memory::drop`, while resource objects release their reference separately in `Resource::drop`. To track allocator blocks that reuse bytes inside an open section and find when the CPU consumes GPU-written data, the implementation will need events at those boundaries.

## Offline placement replay

```sh
cargo run --locked -p victory -- umem-sim /path/to/game_scarlett_master.exe
cargo run --locked -p victory -- umem-sim /path/to/game_scarlett_master.exe --bar-mib 0
```

The replay reads the executable's PE headers and reports the title budget
selected by `--console`. Supply local RDS5 packages with repeated `--texture`
flags to include their declared unpacked sizes in the modeled resident texture
inventory. Reads and writes are simulated. Adjust `--window-mib`, `--hot-mib`,
`--bar-mib`, `--pcie-gbps`, and `--in-place-mib` to test the assumptions.

The table compares copies with learned placements for synchronous and
asynchronous submission. The separate-buffer scenario estimates the effect of
physically splitting a 27 MiB constant range from a 147 MiB writable range.
That split still needs renderer work. RAM and VRAM figures cover modeled layer
buffers. Title memory, driver allocations, and command allocators need separate
Windows measurements. A driver can also refuse an otherwise eligible opening,
and opening private title memory can pin its pages in RAM.

## What it cannot change

- The title's own memory (13.5 GB in the Series X profile, 8 GB in the
  Series S one) stays: that is the console's memory.
- Textures in the console's tiling are converted on every kind of PC.
- The order the title's writes and the GPU's reads must keep still needs
  the write watch: in place only removes the copy, not knowing when a write
  happened.
- On a discrete card the bus stays some 30 times slower than the card's
  memory; what the GPU reads many times a frame must be in the card's.
- The card's own time (about 36 ms in the city street on an RX 7900 XTX) is
  not touched by any of this.
