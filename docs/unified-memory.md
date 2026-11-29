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
on every sample.

| Pressure | Title windows | Texture staging | Idle snapshots | Speculative texture work per frame |
| --- | ---: | ---: | ---: | ---: |
| Normal | 1,024 MiB | 384 MiB | 128 MiB | 64 MiB |
| Low | 512 MiB | 192 MiB | 32 MiB | 32 MiB |
| Critical | 256 MiB | 64 MiB | 0 MiB | 16 MiB |

Window and staging budgets are targets. Buffers that were recently used or
are still held by a list or descriptor can keep a cache over budget. The
sweep reclaims eligible entries oldest first and logs the bytes it selected
and retained. Empty staging blocks still observe the pool's reuse delay
before release. Demand texture uploads keep their existing path. The game
continues to control the lifetime of its live allocations.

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
