# VIctory, AMD and NVIDIA tree

A fork of [VIctory](https://github.com/Marvisak/VIctory), a compatibility layer
that runs an Xbox Series title natively on Windows from files the user supplies.

This tree joins two forks that started from the same commit (VIctory-7900XTX
`0a43566`):

- **Belobug's `a-publier`** (2026-11-26): speed on an AMD RX 7900 XTX, the
  renderer patches, and most of the work below.
- **codec_d's `cool_fox`** (2026-11-25): NVIDIA (RTX 5090) and 32 GB RAM work,
  the Wave32 shader fixes, the residency budgets and the `Play-VIctory.cmd`
  launcher.

**This repository contains no game files, code or assets.** You need your own
copy of the game. It is not affiliated with or endorsed by the game's developer
or publisher.

## The goal

**A stable 30 fps (33 ms a frame) or more, without ray tracing, on AMD and
NVIDIA cards, then on PCs with 32 GB and later 16 GB of RAM.**

The way there is **porting, not emulating**: patching the title's renderer so
it behaves the way a PC renderer does, and giving the GPU the title's memory
where it lies, rather than having the layer watch and copy the console's
shared memory every frame. That watching and copying is what holds both the
frame time and the memory up today ([docs/unified-memory.md](docs/unified-memory.md)).
Shaders are translated ahead of time. Ray tracing stays optional and off by
default.

## Where it stands

**The merged tree has not been run yet.** It type-checks for Windows and passes
the CI lint checks; the tests that run outside Windows pass. Every number below
was measured on one of the two forks before the merge. What was added since is
in "New since the merge"; one test run (`VIctory.cmd`, choice 4) measures it.

### New since the merge

Everything here is off by default or only measures, until a run says it helps.

| What | Switch | State |
|---|---|---|
| Every shader translated ahead of time, for this PC's GPU or another's | `victory shaders --gpu`, `play.ps1 -Prepare` | All 25,889 distinct programs translate on both AMD and NVIDIA. Microsoft's DXIL validator accepts 25,818 per profile. The other 71 are mesh shaders over D3D12's 32 KiB output limit. Their outputs are trimmed per pixel-stage pairing, and every pairing then fits (6,794 of 6,794 validate): pixel shaders declare only the inputs their optimised code still reads. NVIDIA's bounded wave64 fallback covers decal trails and triangle clipping. The decal scans keep their group barriers, and triangle clipping keeps the full 32 KiB of title LDS by putting its wave meetings in a scratch buffer. `VICTORY_WAVE_WIDE=0` disables this fallback. The translator also corrects reciprocal rounding in screen-space reflection binning. The 195 voxelization pipelines translate to a host vertex and geometry shader. Windows rendering remains a tester check. |
| A leak fixed: placed textures' filler set grew for the whole run | — | on |
| Keep the last complete save when a newer save manifest is incomplete | — | on, with compatibility for existing saves |
| Water mosaic fix: group-shared constants thread 0 writes are written even when its pixel left early, and a console skip is kept where the code it skips would loop forever with no lane running (LarpCity 9a42871, from Darner) | — | on; 19 shaders change on NVIDIA, 19 on AMD by a few instructions; the five water volumetrics shaders grow 0.5–1.3%. Translator version 6. Untested on a GPU |
| Performance setting: **Safe** (the launcher's default and `play.ps1 -Performance safe`) turns on the changes with no known effect on what is drawn: a compiler kept for gameplay, the pipeline cache saved on exit, remembered pipelines, memory-aware warmup, the compile RAM guard, the driver cache trim, culling that waits for its pipelines, fast-trace ray-tracing top levels. **Everything** (`-Performance all`) adds the untested speed changes: send as prepared, root constants, refresh spans, GPU-only draw counters with lean budgets, shared GPU comparisons, direct readback, pooled geometry, drive detection, wave64 skips kept, mesh programs' own counts, and unified memory (`VICTORY_UMEM=place` with sharing that does not wait: the first run learns which game memory the card can read where it lies, the runs after apply it; the plan is per graphics card, in the cache folder's `umem`), and learning which shader writes the CPU never touches (`VICTORY_GPU_WRITES=learn`, below). **Off** is the plain engine. Safer settings and tester runs leave it off (each test turns on its own) | launcher **Settings → Performance and memory → Performance**; `scripts/play-presets.json` `performance_safe` / `performance_all` | Safe on by default. Everything translates some shaders differently: run Prepare graphics again after switching to or from it. With Everything, play once to let unified memory learn; its gains come from the second run on. The Unified memory setting, if set, wins |
| Engine build: the installer carries two engines. `victory.exe` is the optimized build (release profile: thin LTO, one codegen unit) and plays by default; `victory-diag.exe` is the diagnostics build (the per-frame measurement lines) and runs tester runs and recordings, or plays when chosen. Both translate shaders alike (the optimized one is built with `victory-shader/diagnostics`), so they share the shader cache and prepared pipelines | launcher **Settings → Performance and memory → Engine build** (`engineBuild`: Optimized or Diagnostics) | The optimized build is not yet measured against the diagnostics one on a PC |
| From VODKA (a LarpCity fork): large submissions sent in groups as they are prepared, the driver's shader cache trimmed from RAM, pipeline workers that follow free memory, mesh programs' own vertex and primitive counts, the culling chain waited for, ray-tracing top levels built for fast traversal, a whole-program `fast` build profile | `VICTORY_SEND_AS_PREPARED`, `VICTORY_DRIVER_CACHE_TRIM`, `VICTORY_COMPILE_RAM_GUARD`, `VICTORY_MESH_EXACT`, `VICTORY_CULL_FIRST`, `VICTORY_RT_FAST_TRACE` | on in the launcher's default Performance setting (VODKA has them on by default); off in the engine alone and in Safe mode. Ray queries also skip procedural primitives (the layer builds triangles only): on, translator version 7. Untested on a GPU |
| Mirror makeup fix: a pixel program's color exports go to the targets the console numbers them for (`CB_SHADER_MASK` packs them over the enabled targets), from LarpCity #3260/#3261 by way of VODKA. Faces in mirrors had turned dark and glossy | — | on; 221 pixel programs change, nearly all `PS_BakeDecorations_*` (makeup and tattoo baking); all still validate. Translator version 8. The fix's other half (the decoration blur reading past its 16-byte weights view) already reads zero here: VIctory reads that view through a bounded raw view. Untested on a GPU |
| Normalized buffer loads up to 16 bits use a split reciprocal for the same rounded result with fused or unfused multiply-add (LarpCity #5515) | — | Translator version 9. On each GPU profile, 9,764 of 25,889 programs emit different DXIL. The validator accepts the same 25,818 and reports the same 71 mesh limits. Run **Prepare graphics** after updating. |
| Retain queued DirectStorage file handles and give real-time reads their own priority class | — | on |
| Host lists' allocators made afresh (they held 9 GB) | `VICTORY_ALLOCATOR_TRIM` | off, in `-Memory` |
| A commit reserve: an allocation Windows refuses at its limit is tried again instead of ending the run | `VICTORY_COMMIT_RESERVE_MB` | off, 512 in `-Memory` |
| The unified-memory plan in shadow mode: what reading title memory in place would save, logged every 10 s | `VICTORY_UMEM=shadow` | measures only, in `-Memory` |
| The unified-memory plan applied: copies of title memory a learned plan names made in place (the card reads the title's bytes where they lie) or in the BAR, from the run after the one that learned it | `VICTORY_UMEM=place`, `play.ps1 -Umem place`, launcher 8 | off; not yet in a run |
| The renderer patches together | `play.ps1 -Port` | off; each measured before (57-75 ms to about 45) |
| Which title functions record, close, and submit lists, and what the allocator table holds | `VICTORY_CALLERS`, `VICTORY_ALLOCATORS` | measure only, in `-Census` |
| The allocator hook: every block the title's heaps hand out and take back, counted per allocator | `VICTORY_ALLOC_HOOK`, `play.ps1 -AllocHook` | off; observation only; its stubs tested by running them (Rosetta), not yet in the title |
| The BCPack cache: texture chunks the console's hardware unpacks are unpacked once ahead (`victory textures`) instead of on the CPU while streaming | `VICTORY_BCPACK_CACHE`, `play.ps1 -Textures` | off; tested on the title's files on a Mac (all 3,675 chunks of one file), not yet in a run |
| The title's threads placed on the PC's processors, not on the console's numbers | `VICTORY_AFFINITY`, `play.ps1 -Affinity title` or `spread` | on (`free`, as Larp runs); `title` keeps the console's pinning; not yet measured in a run of ours |
| Eight list-recording threads in place of the title's five (Larp's patch, same build) | `VICTORY_SUBRENDER_WORKERS` (6 to 8; 5 keeps the title's) | on (8); not yet measured in a run of ours |
| Launchers, a menu and a window, with a test run that saves its log | `VIctory.cmd`, `VIctory-GUI.cmd` | new |

### RX 7900 XTX (Belobug's `a-publier`, 2026-11-26)

Windows 11, Intel i9-12900K, 64 GB of RAM, Radeon RX 7900 XTX (24 GB), ray
tracing off.

| | |
|---|---|
| City street, Series S profile, renderer patches 1, 2, 5, 6 and 7 on | about 45 ms a frame (about 22 fps, 44.9 ms in run merge-5) |
| Same, patches 1, 2, 5 and 6 | 45.6 ms, p95 47 ms |
| Same, patches 1, 2 and 5 | 47.3 ms (about 21 fps), p95 49 ms |
| Series X profile, patches 1+2 | about 53 ms (about 19 fps) |
| Same scene before the patches | 57-75 ms (13-17 fps) |
| Shaders the title uses that translate | all of them (25,790 of 25,985 before the geometry stage was translated; the rest were the voxelization geometry shaders) |
| Memory | about 30 GB of private memory, 10.5 GB of VRAM |

What sets the frame is the one thread that submits the title's work to the
card (about 40 ms); the card itself needs about 36 ms and waits about 7 ms a
frame with nothing queued.

### RTX 5090 (codec_d's `cool_fox`, 2026-11-25)

A PC with 32 GB of RAM, Series S profile, the `pareto-residency` settings
([docs/bug-journal.md](docs/bug-journal.md)).

| | |
|---|---|
| Opening street, 120 intervals of over 1,000 draws a frame | median 54.3 ms a frame (about 18 fps), 39 intervals at or under 50 ms |
| Memory | 34.42 GiB peak commit, no out-of-memory errors |

### Reports from other GPUs (Belobug's tree)

| GPU and build | What the contributor observed |
|---|---|
| Radeon RX 9060 XT (16 GB), `cd8dfc0` with local changes | In the same Series X interior at 1080p, the game averaged 19.8 fps with ray tracing off and 15.6 fps with it on. Indirect lighting showed white patches and dark smears. [Run settings and results](https://github.com/Belobug/VIctory-Belobug-AMD/issues/313) |
| GeForce RTX 3090 (24 GB), `a-publier@cd8dfc0` | The prison rendered. Two warm Series S runs averaged 545 and 532 ms per frame, before this tree's NVIDIA shader fixes were merged in. The contributor reported 10.0 and 10.2 GB of VRAM. [Run settings and results](https://github.com/Belobug/VIctory-Belobug-AMD/issues/333) |
| Intel Arc B580 (12 GB), revision unreported | Startup and initial menu navigation worked. Further menu interaction slowed to about 0.7 fps before D3D12 device removal. [Crash report](https://github.com/Belobug/VIctory-Belobug-AMD/issues/98) |

### What PC it needs

- Windows 10/11 x64, a CPU with AVX2, a Direct3D 12 GPU with shader model 6.6
  and mesh shaders.
- **64 GB of RAM recommended.** Earlier runs fit 32 GB with the residency
  budgets (`Play-VIctory.cmd` turns them on). The title's own memory is
  about 13.5 GB in the Series X profile and about 8 GB in Series S, before
  adding the layer's allocations. Experimental **Low-memory mode** targets
  Series S on 16 GB of installed RAM. Native Windows validation is pending.
  On a PC with under 24 GB of RAM or a card with under 10 GB, the launcher
  fits Series X settings to Series S at the game's own resolution,
  without PC upscaling or frame generation, and says so in the report
  (`Console profile changed:`). `VICTORY_ALLOW_SERIES_X=1` in Extra switches
  keeps Series X. The engine protects explicit Series X launches from older
  launchers on PCs with under 24 GB installed. Other launches on those PCs
  automatically use the low-memory budgets unless `VICTORY_LOW_MEMORY=0`.
- At least the 10 GB or so of VRAM the runs above used.

### What is known to be wrong

- Trees, signs and far objects flicker in the distance in some places
  (suspected: an indirect record that uses up its list's budget;
  `VICTORY_INDIRECT_REST=0` is the experiment).
- Lighting is too bright or too dark after walking indoors until the title has
  run for a while; rooms with little direct light are too dark without
  `-RayTracing`.
- Textures of what just came into view appear late while the title streams.
- A run with pipelines no earlier run made stutters while the driver makes
  them (see "Before the first run").
- Recording a frame in the world makes the title's own watchdog end it.

## How to run it

### PlayStation controllers on Windows

Starting with 0.2.5, connect a Sony DualShock 4, DualSense, or DualSense Edge by USB or pair it in Windows Bluetooth settings. Press a button in the game. VIctory reads the controller directly and the game shows its Xbox prompts.

| PlayStation control | Game input |
| --- | --- |
| Cross, Circle, Square, Triangle | A, B, X, Y respectively |
| Options, Share (PS4) or Create (PS5) | Menu, View respectively |
| L1 and R1 | LB and RB |
| L2 and R2 | LT and RT, including partial presses |
| Left and right sticks, L3 and R3 | Corresponding stick movement and stick clicks |
| D-pad | Matching direction, including diagonals |

The native PlayStation path handles standard gamepad input. Touch gestures, the PS button, vibration, and adaptive-trigger effects are outside this mapping.

### Tauri launcher for Windows testers

1. Run **umemVI Setup** on Windows 10 or 11 x64. Keep the suggested
   install location. Before clicking Finish, choose **Simple** for Play and
   guided help, or **Advanced** for shader preparation, diagnostics, and logs
   on the home screen. Leave **Open umemVI** checked. Setup includes
   the engine and downloads Microsoft WebView2 if this PC needs it.
2. Click **Choose game folder** and select the folder where you copied your
   game files. If the files are on an external drive, connect it first.
3. Click **Play**. The launcher remembers the folder and your switches.
   The first launch may take a few minutes.

Both views share the engine and your saved launcher settings. Use **Show
advanced tools** or **Hide advanced tools** to change the home screen for this session.
The choice you made in Setup is used each time the launcher opens.

The **Automatic** preset picks graphics and memory settings for the PC.
**Keyboard and mouse** enables PC-style controls. The home screen offers
**Prepare graphics**, **Game logs**, and the launcher guide. Open **Help**
to try safer settings or check rendering. **Save report** writes the latest
session and its last startup checkpoint to one text file, which may include local paths.

**Settings** opens the searchable options for your console profile, output resolution, 4K
FSR/DLSS settings, GPU selection, ray-traced lighting, NVIDIA Wave64 shaders,
renderer patches, texture cache, RTX residency preset, thread placement,
unified memory, PC-style controls, performance overlay and diagnostics.
Use the **Display settings** and **Control settings** shortcuts from home to
adjust the frame-rate cap, overlay, mouse and controller preferences. **Reset
section** restores the open section's defaults when you save. **Prepare
graphics** shows how far the pipeline pass has progressed.
Choose **Window mode → Borderless fullscreen** on the home screen to fill the
current monitor on the next launch. Press **Alt+Enter** to switch in-game.
Use **Extra engine switches** for other documented `VICTORY_*` settings.
**Help → Clear graphics cache** discards prepared shaders, recorded and
compiled pipelines and other derived engine data. Close the game first.
Saves and launcher settings are kept.

**Record a memory test** in advanced tools keeps the selected play settings and records installed RAM, per-second process and system memory, Windows paging rates when available, frame intervals, and periodic memory maps. It also records active page-file capacity and usage at startup and normal shutdown. The paging counters cover the whole PC. Enable **Allocator tracing** for a separate run that includes allocation lifetimes. Use `cargo xtask compare-runs <report-file-or-session-folder>` to summarize the results.

Use **Show advanced tools → Tester runs → Compare reports** to compare two saved text
reports in the launcher. The comparison shows frame intervals, memory use,
paging, and storage and pipeline waits when available.

The Larp-inspired controls are optional. **Batch completed command lists**
returns reset, fence-complete lists to the idle pool together.
**Reuse graphics binding lookups** reuses the stride-table address until the
host list or bound heap changes. **Game streaming workers** caps concurrent
reads and decompression. **Graphics preparation workers** caps offline shader,
pipeline and texture preparation at the engine's normal limit or lower.
Recommended performance settings use `VICTORY_DSTORAGE_IO=auto`, which uses
parallel handles on drives that report no seek penalty and a single handle
otherwise. Test 5 (`VICTORY_NVIDIA_DYNAMIC_USER_DATA=1` among others) checks an
NVIDIA graphics-constant workaround for black or flickering objects. It
uses a separate shader-cache key and leaves compute translations unchanged.
Recommended settings skip unchanged D3D12 root constant writes within a
command list (`VICTORY_CACHE_ROOT_CONSTANTS=1`) and summarize recorded memory
refresh ranges and GPU writes when each list closes (`VICTORY_RECORD_REFRESH_SPANS=1`).
Test 4 also sets `VICTORY_LEAN_INDIRECT_BUDGET=1` with GPU-only draw counters, which
removes reporting atomics from the indirect clamp shaders. Compare with
`gpuOnlyIndirectBudget` alone to isolate the shader change.
Test 4 also sets `VICTORY_CARD_COMPARE_RUNS=1`, which shares overlapping GPU comparisons
while keeping each declared byte range for write-back. Compare it with Test 2.
**Identical pipeline reuse** can measure how often the game requests an exact
match for a pipeline that is ready, or share that pipeline and skip a new
host root signature and pipeline load or build. It defaults to **Off**.

**Check upload memory (test only)** (`VICTORY_UPLOAD_FEED_CHECK=1`) monitors
one ordinary command-list upload arena. It compares staged bytes with snapshots
taken at command-list close and on explicit CPU writes Victory sees. It also
reports observed GPU use relative to allocation reuse.
The option defaults to **Off**. [Tester steps](WINDOWS-TESTER-GUIDE.md#check-one-upload-arena)

**Live upload feed (experimental)** (`VICTORY_UPLOAD_FEED=1`) uses verified
command-list snapshots for one ordinary upload arena by default.
`VICTORY_UPLOAD_FEED_ARENAS=4` enables the wider trial with up to four arenas
and 16 MiB of snapshots. The existing upload and submission fence paths
handle GPU transfer and retirement. Compare the check-only, one-arena, and
four-arena tester runs on the same route.

**Reduce graphics warmup under memory pressure** (`VICTORY_PIPELINE_PRESSURE=1`)
defers speculative pipeline builds when Windows commit headroom drops to
4 GiB or less, or the residency controller reports pressure. With exact
pipeline reuse off, it keeps up to 64 warmed graphics pipelines that have
yet to be requested and releases them under pressure. Claimed pipelines and
opening-scene producers keep their normal lifetimes. The session log reports
warm results claimed and released.

**Remember graphics pipelines** (`VICTORY_KEEP_DRAWN_PIPELINES=1`) gives
priority to graphics pipelines reached by draws on earlier runs. It also
prepares a bounded set during the first world load on the checked title
build, retains up to 128 speculative results, and releases them under
memory pressure. Test 3 turns it on.

**Pool streamed geometry on the GPU** (`VICTORY_STREAM_GEOMETRY=1`) uses
reserved D3D12 buffers and a reusable tile pool for finalized, read-only
placed buffers, when the device and memory budget allow. It caps live
geometry allocations at 256 MiB and uses the existing upload and retirement
fences. The pager can capture small uploads at placement within a 16 MiB
snapshot budget. Test 3 turns it on.

**Read completed GPU results directly** (`VICTORY_DIRECT_READBACK=1`) serves
checked read locks on compatible single-surface linear textures from a
completed GPU readback. Mappings stay alive through Unmap. Tiled water
textures retain their existing copy-back path. Test 4 turns it on; the report counts the direct
reads.

**Test 3 · Smoother loading** compares a warmed Series S drive in the
launcher. DirectStorage reuses up to 4 MiB of idle CPU scratch by default.
Set `VICTORY_DSTORAGE_REUSE_SCRATCH=0` to compare with fresh allocations.
Test 3 enables `VICTORY_PIPELINE_RESERVE_WORKER=1`, which leaves one
compiler available for requested work once frames begin if there are at
least two general workers. It also enables `VICTORY_PIPELINE_SAVE_ON_EXIT=1`,
which defers binary cache writes during play until normal exit. Both pipeline
switches default off. [Tester steps](WINDOWS-TESTER-GUIDE.md#check-streaming-and-stutter)

The home screen's **Play preset** offers **Custom settings**, **Automatic**,
**Low memory**, **Balanced**, and **Higher detail**. Automatic picks from
the built-in presets at launch using RAM, dedicated graphics memory, and
CPU count. It uses Low memory when it cannot identify the GPU on a multi-GPU
PC. The numbered tester runs apply their fixed settings for each session.

For a CrossOver install check, run `node build.mjs --cross --crossover` from `launcher/` with the Windows cross-build tools. The resulting `umemVI-CrossOver-Windows-x64-setup.exe` skips the Microsoft WebView2 installer step. The launcher still needs WebView2 installed in the same bottle. To test the engine independently, use the bottle's Run Command to run the installed `victory.exe` with `--version`. [CrossOver guide](https://support.codeweavers.com/en_US/crossover-mac-user-guide)
When texture caching is enabled, **Prepare graphics** also builds the BCPack
cache. Import a pipeline list before preparing shaders, or export your own
recorded list after playing.

To compare unified memory, start a **memory learning run** from Advanced
options, play for about ten minutes, and quit. Choose **Start apply run**
and repeat from the same save and location. The launcher reuses the learning
run’s options and keeps each run’s logs. Keep the launcher open between runs.

Build the installer on Windows with the pinned Rust toolchain, the MSVC C++
build tools, a Windows SDK, and Node.js 22. From the repository root:

```powershell
cd launcher
npm ci
npm run build
```

The setup executable is under
`launcher/src-tauri/target/x86_64-pc-windows-msvc/release/bundle/nsis/`.
The **Windows launcher installer** workflow runs on pushes to `main` and can
also be started from Actions. Each successful build gets its own GitHub
release titled **umemVI v&lt;version&gt; — Windows x64** and tagged
`windows-build-<run-id>-<attempt>`, with the x64
installer and its SHA-256 checksum. The installer includes the engine,
launcher, and pinned AMD and NVIDIA runtimes. It can download WebView2 if
the PC needs it.

#### Automatic updates for Windows testers

Install the first signed umemVI build manually when moving from VIctory Launcher. The renamed Windows installer registers umemVI separately. Keep your app data if you uninstall the old launcher so umemVI can use your saved game location, options and past reports.

If **Updates** says the current build was packaged without
automatic updates, install a build whose release assets include
`launcher-update-<version>.sig`. A release with only the installer and its
checksum is available by manual download.

umemVI checks public GitHub releases on startup and about once an hour while open. In either
launcher view, open **Updates** to **Check for updates** or turn
automatic updates on or off. The launcher can check public releases without
a GitHub account.

If your launcher only checks pre-releases, install a newer signed build
from GitHub once. Launchers with regular release support also see signed
legacy pre-releases during the transition.

When a newer signed build is available, umemVI waits for any launcher session
to finish. **Updates** shows how much has downloaded and offers **Cancel
download** until verification starts. If a transfer stalls, you can retry
or use **Open downloads** to get the installer directly. umemVI verifies
the installer and its version before running setup and reopening the launcher.
Setup replaces the launcher, engine, and bundled GPU runtimes. Your game
folder, launcher view, and settings carry over.

The Updates panel shows the installed and available versions, the last
successful check, and a release notes link. After an automatic installation,
the reopened launcher shows **Updated to v…** once. The installer writes
that confirmation after it finishes copying the new files.

#### Publishing a signed update locally

Use the Windows build tools above and Python 3. From `launcher/`, run `npm ci`
and generate a signing key pair once. Keep a secure backup and use the same
keys for future releases.

```powershell
npx tauri signer generate --write-keys "$env:USERPROFILE\victory-updater.key"
```

Choose a version higher than the last signed release, then build the update.
The command includes the engine and stages the pinned AMD and NVIDIA runtimes.

```powershell
$env:VICTORY_LAUNCHER_VERSION = '0.3.42'
$env:VICTORY_UPDATER_PUBLIC_KEY = (Get-Content -Raw "$env:USERPROFILE\victory-updater.key.pub").Trim()
$env:TAURI_SIGNING_PRIVATE_KEY = "$env:USERPROFILE\victory-updater.key"
$env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = [Net.NetworkCredential]::new('', (Read-Host 'Updater key password' -AsSecureString)).Password
npm run build:update
Remove-Item Env:TAURI_SIGNING_PRIVATE_KEY, Env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD
```

The command prints the upload folder and its release tag, such as
`windows-build-manual-0.3.42`. On the repository's **Releases** page, create
a regular release with that tag and upload all three
files from the printed folder. Publish the release when the files are in
place. The launcher discovers it through the same update check.

On Mac, set the same version and signing variables in your shell and run
`npm run build:update -- --cross` with `cargo-xwin`, LLVM, and NSIS installed.

#### Publishing signed updates with GitHub Actions

Set the GitHub Actions repository variable
`VICTORY_UPDATER_PUBLIC_KEY` to the public key contents and the repository
secrets `TAURI_SIGNING_PRIVATE_KEY` and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`
to the private key contents and its password. The workflow publishes a
`launcher-update-<version>.sig` asset beside the installer on `main` when
signing is configured. If switching between manual and workflow releases,
ensure that each published update's version exceeds the previous one's.
Tauri update signatures protect automatic updates. Windows Authenticode
signing is a separate step. [Tauri signing documentation](https://v2.tauri.app/plugin/updater/#signing-updates)

### Running from source

Install the pinned Rust toolchain and the MSVC C++ build tools with a Windows
SDK. Copy `victory.example.toml` to `victory.toml` and set your paths there,
outside this folder.

### The launcher (`VIctory.cmd`)

Double-click `VIctory.cmd` (or run it from a terminal). It asks once for the
folder of your copy of the game and keeps it in
`%LOCALAPPDATA%\VIctory\game-dir.txt` (`VICTORY_GAME_DIR` wins if set), and
offers to build VIctory if it is not built yet. Then:

| Choice | What it does |
|---|---|
| 1 Play | `scripts\play.ps1` with its settings |
| 2 Play, safe mode | `-Safe`: without the newest, faster ways (try it when something is wrong) |
| 3 Prepare | `-Prepare`: every shader translated ahead of time, then the pipelines earlier runs used (before the first run; can be stopped and go on later) |
| 4 Test run | `-Memory -Census` with the log at info level, written by `victory.exe` to `%LOCALAPPDATA%\VIctory\runs\test-<date>-<time>\` (`log.txt`, `output.txt`, and `pc.txt`: Windows, CPU, RAM, GPU and driver, the VIctory commit, the run's length; no names of the PC or its user). Play about ten minutes, most of it in the open world, then quit; it counts the measuring lines, shows the last shadow-mode line and opens the folder |
| 5 | choose another game folder |
| 6 | build (`cargo build --locked --profile diag -p victory --features diagnostics`) |
| 7 Test run with the allocator hook | the same as 4 plus `-AllocHook`, into `runs\hook-<date>-<time>\`; make a plain test run (4) first, so that one log stands if this one does not |
| 8 Memory plan test | two runs of 4 with the renderer patches (`-Port`), into `runs\umem-<date>-<time>\1-learn` and `2-place`: the first learns where each copy of the game's memory is to live (`-Umem shadow`), the second puts them there (`-Umem place`). Play both at the same place, from the same save |

`VIctory.cmd 4` starts the test run directly. The log can hold paths of your
PC (the game folder): look it over before sending it to anyone.

**In a window (no console):** double-click `VIctory-GUI.cmd`
(`scripts\launcher-gui.ps1`, Windows Forms: nothing to install; its
*Desktop shortcut* button puts one on the desktop). Everything is in the
window:

- **Game**: the folder of your copy (as dumped from your console), checked
  for `game_scarlett_master.exe`, `shaders.rpf`, the archives and texture
  files, and for `.part` files a copy left unfinished.
- **VIctory**: *Build VIctory* (diag or release) runs cargo hidden, its output
  in the window; a link to rustup.rs if Rust is not installed.
- **Options**, kept for next time in `%LOCALAPPDATA%\VIctory\launcher.json`:
  Safe mode, Ray tracing, Renderer patches (`-Port`), Texture cache
  (`-Textures`), Memory measures, Map the game's code, Allocator hook,
  Detailed log; Game threads (`-Affinity`), Unified memory (`-Umem`), FSR at
  4K, the GPU to prepare shaders for, and more `VICTORY_` settings one a
  line. Each says what it does when pointed at.
- **Upscaling**: the folders of AMD's FSR DLL and of NVIDIA's Streamline
  (DLSS), and which to start with; F4 in the game switches (below).
- **Run**: Play, Prepare shaders (and the texture cache with that option),
  Test run, Memory plan test (two runs, the second asked for when the first
  ends), Stop, the runs folder. What a build or a run says shows below as it
  goes and is kept in `%LOCALAPPDATA%\VIctory\runs\<kind>-<date>-<time>\`
  (the last ten plain play sessions; every test run).

Both launchers keep the same game folder. If the window does not open,
`VIctory.cmd` shows the same in a console.

The launchers run PowerShell with `-ExecutionPolicy Bypass` for their own
scripts only. **They have not been run on Windows yet** (written and reviewed
on macOS); `scripts\play.ps1` and `Play-VIctory.cmd` work without them.

### The RTX launcher (`Play-VIctory.cmd`)

```powershell
cargo build --release --locked -p victory
$env:VICTORY_GAME_DIR = 'D:\Games\MyDump'
.\Play-VIctory.cmd pareto-residency
```

It uses the Series S profile and the settings codec_d's tree tested on the
RTX 5090, including what that tree had on by default and is a switch here
(`VICTORY_RESIDENCY`, `VICTORY_FALLBACK_HEAPS`, `VICTORY_SWEEP_PER_HEAP`,
`VICTORY_XMA_REFILL`, `VICTORY_DSTORAGE_STAGING_MB=256`). Its shader cache is
under `%LOCALAPPDATA%\VIctory\cache-pareto`; `VICTORY_CACHE_DIR` sets another.

### The PowerShell launcher (`scripts\play.ps1`)

```powershell
cargo build --locked --profile diag -p victory --features diagnostics
scripts\play.ps1 -Exe <path of your copy's executable>
```

- `-Safe` leaves out the newest, faster ways; try it first when something is
  wrong.
- `-RayTracing` turns the title's ray-traced indirect light on.
- `-Fsr4K quality|balanced|performance`: PC FidelityFX at 3840×2160 (below).
- `-Build release` uses `target\release`; `diag`, the default, requests light
  DRED (needs `--features diagnostics`).
- `-Memory` is a measuring run of the ways to free memory that are built but
  off: title memory read in place (`VICTORY_INPLACE=1`), the allocator trim,
  residency, the commit reserve, and a memory map once a minute; and what
  the unified-memory plan would save (`VICTORY_UMEM=shadow`).
- `-Census` is a mapping run of the title's own code that changes nothing:
  `VICTORY_CALLERS=256` and `VICTORY_ALLOCATORS=1` (below).
- `-More @{VICTORY_...='...'}` passes other settings.
- `-LogTo <folder>`: `victory.exe` writes its output to `output.txt` and its
  log to `log.txt` there (what the launcher's test run uses).

`-Safe` and `VICTORY_SAFE=1` (any way of starting `victory`) set the same
`safe` preset of `scripts/play-presets.json`. A switch you set yourself wins
over it, so groups come back one at a time.

### First test run of a new build

The launcher runs steps 1 to 6 by itself: **Tester runs → Run all stability steps** (minutes per step, 30 by default). It stops each step when its time is up, starts the next, and writes `runs\stability-<time>.txt` with the result of each (survived, CRASHED, ended early), its minutes and last checkpoint, and its session folder. Load your save in each step.

Each step: about 30 minutes in the same area, three runs if it crashes.
Note the minutes to a crash or hang, and send `log.txt`, `crashes.log` and
the newest file in `dumps\`. Crash and hang reports name the last
checkpoint reached (image loaded, hooks placed, device made, swap chain
made, first frame, first world frame); the log has each with its time.

| Step | Run with | Minutes to crash/hang | Last checkpoint | Notes |
|---|---|---|---|---|
| 1 | `-Safe` | | | |
| 2 | `-Safe -More @{VICTORY_SUBRENDER_WORKERS='8'}` (Larp's 8 recording threads) | | | |
| 3 | step 2 + `VICTORY_TITLE_HOOKS='1'; VICTORY_FINALS='1'` | | | |
| 4 | step 3 + `VICTORY_INPUT_HOOKS='1'; VICTORY_NO_MODS='0'` (F10 menu, mouse, mods) | | | |
| 5 | no `-Safe` (everything default) | | | |
| 6 | step 5 + `VICTORY_HOST_RT='1'` (hardware ray tracing) | | | |
| 7 | step 5 + `-Umem place` | | | |

The first step that crashes names the group to look at. Run
`scripts\play.ps1 -Prepare` before step 1 so pipeline builds do not count as
hangs.

### Before the first run: every shader ahead of time

```powershell
scripts\play.ps1 -Prepare                 # translate every shader, then make the pipelines earlier runs used
scripts\play.ps1 -Prepare -Gpu nvidia     # translations for another PC's GPU (nvidia or amd)
```

`-Prepare` runs `victory shaders` and then `victory warm --used` with the same
settings as a run, because some `VICTORY_*` switches are part of a
translation; pass the same switches you play with. Both steps can be stopped
and go on later.

`victory shaders --gpu nvidia|amd|auto` translates every shader of your copy
into the cache as for that kind of GPU (`auto`, the default: this PC's), with
no such card needed, so one PC can fill the cache for both. A run's log says
which profile its translations match. A wrong profile only costs cache misses,
never a wrong shader.

Prepare graphics reuses compatible translations from earlier builds of the
same translator version and reports cache hits, translations and failed
writes. Use `victory shaders --refresh` to retranslate those older entries
and compare the output. Replacement shaders reuse the original translation
and load the selected replacement DXIL separately.

The driver's own pipelines are made on the PC that runs the title: `warm`
makes those that earlier runs recorded (`VICTORY_PIPELINE_BOOK=1`, on in
`play.ps1` and the launchers), so a pipeline no run has used yet is still
made the first time it is drawn.

**Help → Prepare all recorded pipelines** runs `victory warm` before play,
including saved pipelines the game had created but never drawn with. The
matching option in **Tester runs** uses Test 2's graphics settings. Full
preparation can take longer and use more disk space. It can resume after
being stopped, and the session report counts pipelines the driver could
not create. Those are listed in `warm-refused.txt` and not tried again until
the translator or driver changes (`victory warm --again` tries them). The
report ends with how much of the time was the driver's compiler and the
size of NVIDIA's shader cache before and after.

Windows pipeline preparation starts as many workers as the lower of free RAM
and available commit allows, and adds more, up to two thirds of the CPU
threads (at most 10), while 4.75 GiB stays free. This limits concurrent
driver compiles on PCs with little memory headroom. `victory warm --jobs`
sets the count explicitly. Mesh shaders cut to what a pixel stage reads are
kept in the shader cache, so workers and runs no longer make them again. Preparation workers run at normal priority and
read their assigned records directly from the pipeline book. Preparation
keeps previously requested pipelines first and batches variants of the
same shaders so workers can reuse translations and compiler state. A worker
takes up to 128 pipelines and can restart between jobs if its private
commit reaches 768 MiB. In-game
compiler threads use normal priority while the loading screen waits for
them and return to their usual lower priority during play. Generated
geometry shaders for rectangle draws are cached by their translated shader
inputs and reused across launches.

**A pipeline list from another PC** saves a first run most of that: `victory
pipelines export <file>` (the window's *Export pipeline list*) writes the
pipelines runs drew with: their keys, the hashes of the game's shaders they
use and their graphics states, no code of the game. On another PC `victory
pipelines import <file>` (*Import pipeline list*) finds those shaders in that
PC's own copy of the game and adds the pipelines to its book; Prepare then
makes them for its GPU and driver, and runs start them early while the game
loads. One list serves NVIDIA and AMD alike. Close the game before importing.

### PC FidelityFX (FSR)

The Windows installer bundled with the upscalers loads the signed DirectX 12
DLL from `upscalers/amd` beside `victory.exe` when PC upscaling is enabled.
Set `[paths].fidelityfx_dir` in `victory.toml` or `VICTORY_FIDELITYFX_DIR` to
override that directory with another copy from the
[AMD FSR SDK 2.4.0](https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/tree/v2.4.0/Kits/FidelityFX/signedbin).

`-Fsr4K quality` selects 2560×1440 input for the retail 1.0.2.1 Series X 4K SDR
profile, `balanced` 2258×1270 and `performance` 1920×1080; all three output
3840×2160 by default (`VICTORY_FSR_4K` with `victory run`). Choose 1440p or
1080p output in the launcher to reduce the workload. Quality then renders at
1706×960 or 1280×720 respectively. Where AMD's SDK does not offer FSR 4.1.2
for the card, the newest FSR 3.1 it offers is used and the log says
so; where it offers neither, the run stops before the title starts. The title
profile and the bridge come from [DexNom/VIctory](https://github.com/DexNom/VIctory/commit/ab34a8b21477c94da2a6cf07249138e8bc84602e).

### NVIDIA DLSS, and the in-game menu (F4)

The bundled build loads [Streamline 2.14.16](https://github.com/NVIDIA-RTX/Streamline/releases/tag/v2.14.16)
and DLSS Super Resolution from `upscalers/nvidia` on NVIDIA RTX cards. Set
`VICTORY_DLSS_DIR` (`play.ps1 -DlssDir`, the window's *DLSS folder*) to
override the bundled location. DLSS takes the title's colour, depth, motion
vectors, jitter and output. Its mode follows the selected quality preset.
With both there DLSS is used; `VICTORY_UPSCALER=fsr` (`-Upscaler fsr`) starts
with FSR. If DLSS does not load, the log and the menu say why, and FSR
serves (`DLSS: not available`). The bundled build still needs a Windows
driver test.

To build an installer with both runtimes, set `VICTORY_UPSCALER_SDK_DIR` to
the staging directory with `amd` and `nvidia` subdirectories before running
`node build.mjs` in `launcher` (add `--cross` for a macOS cross-build). The
packager checks the production DLL and notice filenames listed in
`launcher/build.mjs`.

**F4** in the game opens VIctory's menu (in the panel's corner; the game gets
no keyboard or mouse while it is open): arrows up and down choose, left and
right change, F4 closes.

| Item | What it changes |
|---|---|
| Upscaler | DLSS or FSR, at once (the new one starts its history afresh) |
| DLSS preset | default, J, K (transformer), L, M |
| DLSS jitter | as the game gives it, or flipped (if DLSS shimmers or smears) |
| Performance panel (F3) | the numbers in the corner, on or off |
| DLSS Frame Generation | Toggle it during play when NVIDIA DLSS frame generation was selected at launch |

Under **Frame generation**, the launcher offers experimental **AMD FSR** with Series X PC
upscaling in SDR. It uses the analytical frame-generation provider from AMD's
FSR SDK, and works with either starting upscaler when the required frame data
is available. It can also be enabled with `VICTORY_FRAMEGEN=fsr`. Fresh depth
and motion inputs and ordered submission are required. Changing the upscaler
or its history settings resets interpolation. The log reports preparation
and generated dispatches.

**NVIDIA DLSS** (`VICTORY_FRAMEGEN=dlss`) uses Streamline Frame Generation and Reflex
with Series X PC upscaling in SDR. Use a supported RTX card and enable Windows
hardware-accelerated GPU scheduling. Either starting upscaler supplies depth and motion.
The engine captures scene color before the title's HUD composite and skips interpolation
when the current frame's inputs are unavailable. The session log records the selected
multiplier, input coverage, and the SDK's presented-frame counts.

| Switch | Effect |
| --- | --- |
| `VICTORY_DLSS_FG_MULTIPLIER` | Default 2×. Requests 2–6× and caps the selection to what the NVIDIA GPU and driver report. |

### Hybrid graphics

On a laptop or PC with two GPUs, the runtime prefers a high-performance
adapter with shader model 6.6 and logs its name, PCI IDs and VRAM.
`VICTORY_D3D12_ADAPTER` takes a zero-based DXGI index or part of the adapter's
name (`-More @{VICTORY_D3D12_ADAPTER='NVIDIA'}`). On a laptop, the dGPU-only
(MUX) mode keeps frames off the integrated GPU.

## Streaming pager

For game build 1.0.2.1, regular play uses the VODKA-derived streaming pager
automatically when its five entry points and placement tracking check out.
The pager reserves write-watched title memory, commits measured hand-outs,
and gives pages back after pending DirectStorage writes finish. Eligible
streamed buffers use bounded sparse GPU backing. Complete placed mip spans
reuse their previous upload while their placement generation is current.
Pending GPU writes and readbacks keep the allocation identity rather than
just its address. Safe retry uses the original title pager.

Resource maps reserve the cost of their large blocks before small
allocations can commit new pages. Existing slots can still be reused within
that reservation. An over-budget map is rejected before committing its
blocks or publishing addresses to the title.

Read-only placed pieces capture an upload before the first recorded binding
and keep just their device-local copy after the fence. A piece that becomes
mutable materializes a CPU shadow for copyback. Fully published mip chains
return upload staging after the fence, including chains with levels on
demand. Reserved textures upload only mips with published data and tiles.
Pager releases also retire obsolete staging for partially mapped textures.
Sparse tile mappings precede the first buffer copy on the graphics queue.
The pager uses pooled upload chunks for read-only pieces up to 128 MiB.

Compatible texture readback items use a mapped D3D12 readback buffer.
The title and recorded lists each retain the buffer until they finish.
The original item path handles layouts whose format, pitch or dimensions
differ from the host footprint.

The matched water query can sample a completed linear readback directly.
Other CPU water views keep their title-memory copies. Small texture copies
reuse readback buffers after their fences. Tightly packed matching layouts
copy directly to title memory without retiling. The game log reports
`pager: water query readback hooks installed` and `water_reads` when used.

Regular play reuses sorted GPU write ranges when refreshing and merging
host copies. With residency sampling active, an optional second system-RAM
mirror is declined if it would take free RAM or commit below 1.5 GiB.
The required buffer still gets its coherent host mapping.

The matched frame-heap hooks publish CPU writes from cache writeback,
frame flips, draw packets and command-buffer enqueues. Large device-local
mirrors that contain a verified frame ring can send only the changed part
of an already initialized page. The ordinary watch still covers writers
outside these hooks. The `frame heap feed: transfer window` log reports the
notices received, overflow and upload bytes avoided.

On cards with a reported local budget of up to 12 GiB, title buffers from
1 MiB can use the existing GPU comparison path. The 512 MiB aggregate cap
still applies and a share is reserved for large buffers. Only changed GPU
pieces are fetched for CPU consumers. A confirmed full write to a tracked
pager allocation also avoids rereading the destination on the CPU. The
session log reports the skipped reread volume.
After a synchronous readback, a complete comparison piece that the GPU
already holds only refreshes its hash. CPU edits and clipped pieces retain
the ordinary upload. Reports show the avoided upload volume under
`card copyback: already-current GPU bytes kept resident`.

Pager mip uploads and texture readbacks retain an internal handle to the
allocations supplying their bytes, even if a mip span crosses adjacent
allocations. A retired span cannot be read or written through an old handle.
Known resident pager buffers can supply GPU buffer copies directly while
CGBJ preserves the title's coherent memory view for CPU readers.

Click **Play** to use the pager with your normal graphics preset. umemVI
saves a session log and records frame intervals automatically. After you quit,
use **Save report** on the home screen. Look for
`pager: opened write-watched arena`, `pager: usage`,
`pager: frame transfer summary`, and `startup timing` in the report. The
transfer summary includes reused mip MB, recycled upload MB per frame, and
discarded stale landings. The streamed geometry line reports live GPU-only
bytes, temporary uploads, and CPU shadow promotions.
The report also logs `pager: direct texture readback items` when this path is used.

| Switch | Behavior |
| --- | --- |
| `VICTORY_PAGER_BUDGET_MB` | Overrides the streaming category target in MiB. Auto uses one third of the smaller of dedicated VRAM and the DXGI budget on cards below 10 GiB. The title's total admission pool is retained. |
| `VICTORY_VRAM_PRESSURE_TRIM=0` | Disable additional VRAM-pressure reclamation and the pager category adjustment. The adjustment starts at 90% of the DXGI local budget. |
| `VICTORY_RAM_PRESSURE_TRIM=0` | Disable additional cache reclamation below 1.5 GiB of available physical memory. |
| `VICTORY_SHADER_CACHE_MAX_MB` | Shader disk cache maintenance budget, 4096 MiB by default. A value of zero disables maintenance. Recent entries are retained. |
| `VICTORY_D3D12_DRED=light` | Record D3D12 breadcrumbs and page-fault information. Launcher default. A value of zero disables DRED. |
| `VICTORY_HANG_DUMP` | Seconds without a successful present before collecting a dump. Defaults to 20. A value of zero disables the hang watchdog. |

DLSS Frame Generation pauses and asks Streamline to release its retained
resources when the local video-memory budget is tight. The report records
the pause and recovery. Failed mesh pipeline creation can retry with the
other count mode when its bindings match and the shader fits the output
limit. Use **Help → Check rendering** to collect the
DirectX diagnostics if any objects are still missing.

## Switches

Every `VICTORY_...` switch is described in a comment where it is read.
Commands and debugging switches: [docs/README-fxceless.md](docs/README-fxceless.md).

`VICTORY_DESCRIPTOR_BITMAP=1` enables the bitmap search for free dynamic descriptor slots. It speeds up allocation without changing heap capacity. The Windows diagnostics log reports allocation time and refused tables for comparison with the default allocator.

`VICTORY_ASYNC_QUEUE=plan` enables the two-queue diagnostic adapted from
[VIctory-TUFF](https://github.com/GamingCommunityCC/VIctory-TUFF). Add it under
**Advanced options → Extra engine switches** and look for `async compute plan`
in the session log. It counts game compute submissions, candidates, and new
waits due to texture use, graphics transitions, or shared work such as uploads.
The plan samples recorded texture states and submission dependencies. The game
still uses the existing queue and resource retirement paths in this mode.
Add `VICTORY_CARD_SPANS=1` as well (diagnostics builds, such as the tester
installer) to time each submission on the GPU: the log then has `async compute
card time per frame`, the GPU ms of each kind of submission, and the five
costliest candidates as `async compute candidate` lines, named by their order
among the frame's compute submissions. Pick a costly candidate with no new
wait for the first real two-queue experiment. The stamps add two tiny lists
to every submission, so leave this run out of frame-time comparisons.

**Measure GPU passes** in launcher diagnostics (`VICTORY_GPU_PASS_TIMING=1`)
samples one recording interval after every 240 successful presents in a
diagnostics build. It groups draws, mesh work and dispatches by their shader
set and records their GPU time at the existing submission fences. Each
sample covers up to 64 lists and 128 commands per list. The session report
shows coverage and ranks up to 12 groups per report interval. Use it alone
for pass ranking and turn it off when measuring FPS. [Tester steps](WINDOWS-TESTER-GUIDE.md#measure-gpu-passes-in-the-open-world)
The class totals separate sampled title commands from bridge uploads,
memory comparisons, and indirect clamps. These are totals for the covered
commands. Use the coverage line and the frame meter for context.

**Measure sun shafts, smoke and fire** sets `VICTORY_GPU_PASS_SAMPLE_EVERY=60`
to sample short effects more often. The accepted interval is 60–1,200 presents.

`VICTORY_PIPELINE_PIECES=compute` enables experimental compute pipeline creation
from separate code and metadata. Unsupported descriptions and shaders are
refused at creation so the title can follow its existing fallback. The option
is off by default and covers the console compute method at slot `0x218`.

**Read-only GPU memory** in the launcher starts Off. Verify (`VICTORY_GPU_RO_CHECK=1`) keeps normal write-back checks and logs eligible shader ranges and any byte differences in protected memory. Optimize (`VICTORY_GPU_RO_SKIP=1`) skips read-only portions of shader UAV write-back. Verify takes precedence if both switches are set. Compare the same save and route on Windows before using Optimize regularly.

**Reduce graphics cleanup pauses** (`VICTORY_ADAPTIVE_SWEEP=1`) adapts Darner's pressure-sensitive cleanup cadence to the Windows relay. It runs cleanup at the usual idle points, but can wait up to 15 seconds before draining a continuously busy queue solely for cleanup. Under RAM or VRAM pressure or when memory readings are unavailable, the existing 1.5-second interval applies. Use it with `VICTORY_RESIDENCY=1` (set by the launcher) and leave **Wait for GPU submissions** off. GPU copy verification and the in-place diagnostics probe use the original cadence. `cargo xtask compare-runs` includes forced cleanup counts and waits.

**Shorter pauses for new graphics effects** (`VICTORY_LIMIT_PIPELINE_STALLS=1`) uses TUFF's 25 ms ordinary pipeline wait budget per frame instead of the usual 500 ms. Full-screen passes and known opening-scene and bake producers keep their separate budget. A draw or dispatch can be skipped while the driver is still compiling its pipeline. Warm the shader and pipeline caches first. An explicit `VICTORY_PIPELINE_WAIT_MS` takes precedence. Both launcher options start off and the safer retry clears them.

**Trace shared memory** (`VICTORY_UMEM_OWNERSHIP=1`, off by default) observes XMem physical backing separately from UMEM Learn or Apply. It follows section lifetimes, view aliases, and a limited sample of buffer ranges through host GPU completion. Use a separate play-test run. The `UMEM ownership census` lines report coverage and the full capacity of tracked sections pending completion. [Ownership details](docs/unified-memory.md#physical-backing-ownership)

**Keep draw counters on the GPU** (`VICTORY_INDIRECT_GPU_ONLY_BUDGET=1`) is
part of Recommended performance. Lists that can clear their budget on the
GPU skip the mapped statistics buffer and its diagnostic copy. Per-list
clamp limits stay active and the log reports how many lists use the new path.

**Ray-traced lighting** (`VICTORY_BVH_BUILDER=1`) enables the experimental console BVH shaders. The known ray resolve and activation shaders wait for a viable BVH group and its first submission. If a builder stage fails, the lighting fallback stays available while the builder recovers. Validate interiors, scene changes, and performance on Windows before turning it on for a normal playthrough.

### Renderer patches (off by default while they are tested)

| Switch | What it does |
|---|---|
| `VICTORY_PORT_CONSTANTS=1` | The title's 174 MB constants heap is read by the card where the title writes it: no uploads, no fills |
| `VICTORY_PORT_DESCRIPTORS=1` | The title's descriptor-table stores are patched (byte-checked) to report the slots they write, instead of a scan of ~600,000 slots a frame |
| `VICTORY_PORT_CBV=1` | Translated shaders read constant buffers in place as raw bytes (~22,000 fills a frame to none; -4.7 ms) |
| `VICTORY_PORT_GUARD=1` | The write guards' lock is shared by faults and refreshes, with a claim per 64 KiB block; the submission's planning runs beside it (title threads' waits 29 ms to ~2 ms a frame; -2 ms) |
| `VICTORY_PORT_JOURNAL=1` | The heaps' records are asked for at the title's submit, and the journal's notes are split into 64 parts with locks of their own (the submit thread's waits ~5 ms + 1 ms to ~0.3 ms; -1 to -3 ms) |
| `VICTORY_SKIP_EMPTY_DISPATCH=1` | Skip direct compute dispatches with a zero dimension before binding unless they have bridge lighting work. Logs the count. |
| `VICTORY_WAVE_LOCAL_EARLY=1` | On 32-lane hosts, try keeping EXEC early-outs in Wave64 compute shaders whose local-wave allocation pattern passes the existing checks. Uses a separate shader cache key. |
| `VICTORY_WAVE_KEEP_SKIPS=1` | On 32-lane hosts (NVIDIA), translates each console wave64 compute shader that needs both host waves two ways: with its skip branches kept, taken wave-wide with bounded meetings, and as before. The smaller result is used, and the exact kept-skips form also replaces an approximate one. 57 shaders change: the tiled cascade shadows, submerged water volumetrics and particle updates shrink 10–20% and no longer run what the console skips, and 33 approximate translations become exact. Off by default; part of the shader cache key. In launcher Test 5. Untested on a GPU |
| `VICTORY_SEND_AS_PREPARED=1` | A submission sent ahead that weighs enough (512 steps on 12 logical processors or fewer, 256 above) goes to the card in two or three groups (a quarter, a quarter, a half; `VICTORY_SEND_AS_PREPARED_PARTS=2`), each prepared and sent before the next is prepared, so the card runs the first while the CPU prepares the rest. A cut is taken only where nothing after it reads what comes before writes, runs work of ours, or writes what it reads. `report` plans the cuts and sends as before. The frame-rate line counts the cuts and why others were refused. Off by default. In launcher Test 4. Untested on a GPU (VODKA counts up to 1.3 ms a frame) |
| `VICTORY_MESH_EXACT=1` | Mesh programs pass their own vertex and primitive counts (the console's allocation request) to `SetMeshOutputCounts` instead of the declared maxima, at the block every lane runs before it exports; lanes past a count write nothing. All 8,765 mesh programs take the counts and validate; all 6,794 mesh and pixel pairings still fit. Off by default; part of the shader cache key. In launcher Test 5. Untested on a GPU |
| `VICTORY_CULL_FIRST=1` | A pipeline of the title's culling chain (depth pyramid, cull count resets, meshlet and batch culls) is waited for until it is made (at most 10 s) instead of being dropped past the frame's budget: a dropped one leaves the indirect mesh draws another frame's counts, and trees and objects flicker. Off by default. In launcher Test 3 |

### Memory

| Switch | What it does |
|---|---|
| `VICTORY_RESIDENCY=1` | Budgets under memory pressure: less texture prefetch, idle blocks let go; with 32 GB or less (or `VICTORY_RESIDENCY_LIMITED=1`) a smaller PC's budgets (codec_d) |
| `VICTORY_INDEX_HEAP_SPANS=0` | Rebuild the buffer ranges of bindless descriptors on each refresh. The default reuses an incremental index per heap to reduce CPU work. |
| `VICTORY_REMAP_SPANS=1` | Let a texture refresh read while the game remaps unrelated memory. Overlapping reads still wait or use the existing copy fallback. |
| `VICTORY_VRAM_BUDGET_EVENTS=1` | Check the Windows VRAM budget sooner at safe cleanup points when DXGI reports a change. The periodic check still runs. |
| `VICTORY_ALLOCATOR_TRIM=<resets>` | Replaces a host list's allocator after the given number of resets. Low-memory mode supplies a pressure-based limit and uses a shorter positive override when set. An explicit zero disables recycling. |
| `VICTORY_WINDOWS_BAR_MB=<n>` | Windows of title memory in the card's memory, written by the CPU through a resizable BAR (a captured frame: 36 ms to 32 ms of card time). On by default (3072) with `VICTORY_LOW_MEMORY=1` where the card offers it, while a fifth of its budget is free; `0` turns it off |
| `VICTORY_LOW_MEMORY=1` and unified memory | With low memory on (outside `VICTORY_SAFE=1`), `VICTORY_UMEM=place` and `VICTORY_UMEM_ASYNC=1` are the defaults: the first run learns which title memory the card can read where it lies, the runs after stop copying it. `VICTORY_UMEM=off` or `VICTORY_UMEM_ASYNC=0` turn them off |
| `VICTORY_CARD_COMPARE_RUNS=1` | Experimental. Shares the post-submission hash result for write ranges in the same 64 KiB piece and groups consecutive pieces in one dispatch. The session log reports compare passes and pieces per frame. |
| `VICTORY_CARD_INLINE_READBACK=1` | Experimental. With synchronous submissions, reads back up to 256 KiB across eight declared GPU write ranges before the submission fence. This skips the post-submit hash and second wait for eligible batches. |
| `VICTORY_LEVELS_ON_DEMAND` | Eligible pager textures allocate VRAM level by level on Tier 2 devices. `1` also enables this for other eligible textures. `0` disables it. |
| `VICTORY_TEXTURE_STORE=<folder>` | Larger texture levels kept between runs (about 8 ms a frame for now: off) |
| `VICTORY_DETILE_ARRAY_PLAN=1` | Reuse each mip's tiled-to-linear copy plan across cubemap faces and texture-array slices in the same upload. Off by default. [Tester steps](WINDOWS-TESTER-GUIDE.md#compare-texture-array-uploads) |
| `VICTORY_MEMORY_MAP=1` | Lists what holds the memory |
| `VICTORY_UMEM=shadow` | Unified memory step 1 ([docs/unified-memory.md](docs/unified-memory.md)): every copy of title memory counted as `victory_umem` sees it, and every ten seconds a line ("unified memory shadow") says how many copies the plan would read in place, put in the BAR or keep, and what a frame would copy and move and what would be held, against today. Nothing is placed. The plan's verdicts are learned and kept in the cache folder under `umem`, with separate plans for synchronous and asynchronous runs; on in `-Memory` |
| `VICTORY_UMEM=place` | Steps 2-4 ([docs/unified-memory.md](docs/unified-memory.md)): as `shadow`, and a copy the learned plan names is made where it says when first used: in place (a heap opened on the title's pages, through a view of ours for view memory, anywhere in the address space: no copy, no watching, no refresh) or in the card's memory written by the CPU through a resizable BAR (within the plan's share of it). A region is planned after ten seconds of being read by the GPU with four in five of them the same verdict; shader-written regions stay copies on a discrete card, as do those the CPU reads back from the BAR. Title buffers are put in place only while submissions are waited for (not with the relay or `VICTORY_LATE_WAIT`); windows either way. The first run learns; the next applies. Lines: "unified memory plan (...)" at the first copy, "placed by the plan so far" every ten seconds |
| `VICTORY_COMMIT_RESERVE_MB=<n>` | Holds that much commit from the start (committed, never touched: no physical memory). When Windows refuses memory at its commit limit, the reserve is given up and the allocation tried again, the title's (it traps on the null it would get) and our own (Rust would abort); idle scratch storage goes too, and the reserve is taken again 30 s later once there is room. **Not measured yet**: off by default, 512 in `-Memory` |
| `VICTORY_BCPACK_CACHE=1` | BCPack texture chunks read already unpacked from the cache folder's `bcpack` (`victory_core::chunk_store`), and those unpacked in a run added. The title's texture files hold 10 GB of BCPack (BC1 and BC7) among 33 GB of zlib; the console's DirectStorage hardware unpacks it, our decoder manages 20-60 MB/s a core (`bcpack_workers` in the DirectStorage debug line says how many cores it takes). Unpacked it is 5-35% larger. `victory textures` (or `play.ps1 -Prepare -Textures`) unpacks all of it ahead, once per copy: about 10 GB on disk. The debug line's `store_hits` and `store_misses` say whether the title asks for the chunks as stored |
| `VICTORY_DSTORAGE_BACKFILL=1` | Experimental. When a DirectStorage queue head is waiting for staging space, run up to four requests from other queues that fit. The waiting head gets the next available space that can hold it. The DirectStorage debug summary reports `staging_backfills`. |
| `VICTORY_GPU_WRITES=learn` | The learning half of unified memory on the card's side. Every page of title memory a landing changes (what shaders wrote, put back for the CPU: 16 MB a frame on the water) is counted, and now and then one 4 KiB page of it gets a one-shot guard after it was landed; a touch by code outside the layer before the guard expires (four frames) marks the page as used by the CPU. Only private read-write memory is guarded, never memory the write guards protect. Pages sampled eight times and never touched are the card's alone. Summed over runs in the cache folder's `umem/gpu-writes.txt`; the frame-rate line says how many MB a frame land into each kind. Nothing is skipped yet: leaving those pages on the card (the apply half) waits for what a run learns. Caveat: a CPU read through the layer's own functions (a file write of a GPU-made buffer) is not seen. Off by default; on in Performance: Everything |
| `VICTORY_DRIVER_CACHE_TRIM=1` | A look a minute, five times: the views of NVIDIA's shader cache files (`DXCache\*.nvph`) the driver mapped into the process are taken out of the working set (VODKA counts up to 3 GB of RAM). A number of seconds sets the interval; `report` counts what is resident and takes nothing. Off by default. In launcher Test 3 |
| `VICTORY_COMPILE_RAM_GUARD=1` | Pipeline workers follow the PC's memory: at most 4 with 16 GB of RAM, 6 with 24, 8 with 32 (unless `VICTORY_PIPELINE_WORKERS` is set), and all but two wait before taking a pipeline while free RAM or commit is under 2 GiB, until both are over 3 GiB. Off by default. In launcher Test 3 |
| `VICTORY_AFFINITY=free` or `spread` | The title pins every thread it makes (`SetThreadGroupAffinity`, from its thread wrapper at +0x1ad0fd0) to console processor numbers, which Windows took as the PC's: its five list-recording threads ("Subrender:00"-"04", made at +0x43c38a0) all on processors 8-12, two and a half cores of a 24-thread PC sharing their second threads, and nothing of the title above processor 13. `free` (the default): the masks are not applied, Windows places the threads; `spread`: console processor *b* becomes the PC's *b·n/16* up to *(b+1)·n/16* (the subrender threads on 12-18 of 24). `title`: as given. The launcher's safe retry uses `title` |

### Mapping the title's code (nothing changed, for the port)

The executable keeps no names (299,257 functions, no class names, no
messages), so its graphics layer and its allocators are found by what they do.
What its code showed so far: the allocators are objects with a 39-entry
function table (13 tables), entry 0 allocate(size, alignment), entry 2
free(pointer), 24 owns, 25 a block's header is valid, 33 a block's start;
every allocate and free of a heap takes one lock (the engine's spin lock,
14,456 call sites); the frame allocator and three others free nothing one
block at a time.

The texture files (`data/ttdb/**/*.ttpf`, `victory_game::rds5`) were read
from the title's opener and checked against all 733,010 chunks of the
package: a header, a table of 64-bit entries (offset in 256-byte units, how
the chunk is packed, where it unpacks to), then zlib chunks (84%) and BCPack
chunks (BC1 9.2 GB, BC7 1.0 GB).

The title records its frame's lists on five threads of its own
("Subrender:00"-"04", +0x43c38a0 in 1.0.2.1): its render thread takes the
frame's draw lists from a ring of 128 and hands them out through a queue of
128; the table of those threads has room for five. We give it eight
(`VICTORY_SUBRENDER_WORKERS`), and its masks pinning them to console
processor numbers are not applied (`VICTORY_AFFINITY`).

| Switch | What it does |
|---|---|
| `VICTORY_NATIVE=observe`, `=<pass>,<pass>` or `all` | Observes the sky and water hooks for the supported build. The frame report gives calls, CPU time and command counts per pass. The sky and water replacement table awaits a Windows capture. Requires `VICTORY_THIN=1`. Off by default. |
| `VICTORY_PC_COUNTER_CLEAR=1` | Runs the meshlet counter initializer through a PC-authored D3D12 compute pipeline when the bound buffer matches. The ordinary dispatch handles other bindings. Off by default. |
| `VICTORY_PC_MESHLET_CLEAR=1` | Enables both PC-authored meshlet clears. The offset pass checks the title's dispatch size, element count and UAV range. The ordinary dispatch handles cases outside those checks. Off by default. Available under **Try PC meshlet initialization**. |
| `VICTORY_NATIVE_GPU_SAMPLE=1` | With `VICTORY_NATIVE=observe` and `VICTORY_GPU_PASS_TIMING=1`, samples the shader group, command size and GPU time of draws and dispatches attributed to the sky and water hooks. The launcher’s **Measure sky and water for the PC renderer** run enables these switches and the caller census. Off by default. |
| `VICTORY_CALLERS=<n>` | Samples one ordinary thin-list call in `n` per thread. Explicit list closes and nonempty queue submissions have separate counters and sample one call in up to 16 per operation and thread. The log reports the most frequent pairs of title return addresses about once a minute. Use `victory map-callers <original-title-exe> <saved-report-or-session-folder>` to verify the executable hash and group the latest complete report by operation and x64 function range |
| `VICTORY_ALLOC_HOOK=1` | The allocator hook (`victory_game::alloc_hook`): entry 0 (allocate) of the title's 13 allocator function tables, and entry 2 (free) of the 9 that free, point at stubs of ours that call the title's function and note the call in a ring that never allocates or locks; every 10 s a line per allocator: allocations and frees a second, MB a second, blocks and MB alive. The entries are checked against build 1.0.2.1 first; the stubs keep the Windows x64 convention and are described to Windows' unwinder. Observation only |
| `VICTORY_ALLOC_LIFETIMES=1` | With the allocator hook: once a minute, per allocator, the blocks freed by how long they lived and the blocks alive by age ("block lifetimes", `victory_game::lifetimes`). Follows up to 4 million blocks in memory of its own. Counts only; **not run yet** |
| `VICTORY_ALLOCATORS=1` | 30 and 150 s in, the title's allocator table is read (game 1.0.2.1 only: the lookup's bytes are checked first, and reads that would fault fail instead) and each allocator's function table and first fields logged ("allocator census"): what the allocator hook will be written from |

### From codec_d's tree, switches here

| Switch | What it does |
|---|---|
| `VICTORY_FALLBACK_HEAPS=1` | A list always has a view heap and a sampler heap bound, one slot of ours where the title set none |
| `VICTORY_SWEEP_PER_HEAP=1` | The heap buffer pass runs once a frame for each view heap a list binds |
| `VICTORY_XMA_REFILL=1` | An ended XMA voice goes on when the title gives it input again |
| `VICTORY_DSTORAGE_STAGING_MB=<n>` | DirectStorage staging of at least that much (256: large RPF chunks do not starve the other cores) |
| `VICTORY_DSTORAGE_WORKERS=<n>` | Caps the DirectStorage worker and per-file handle counts at this number or the normal limit, whichever is lower |
| `VICTORY_PREPARE_WORKERS=<n>` | Caps workers for the `shaders`, `warm` and `textures` commands |
| `VICTORY_READY_PIPELINES=measure` or `reuse` | Count exact matches for live, ready pipelines or reuse them during Play |
| `VICTORY_BATCH_LIST_RECYCLE=1` | Returns completed and reset host lists to the existing idle pool in a batch, under the same limits |
| `VICTORY_CACHE_HEAP_BINDINGS=1` | Reuses successful stride-table lookups scoped to the current host list epoch and view heap (launcher: on by default) |
| `VICTORY_STRIDE_SHADOW=0` | Turns off the stride-table shadow, which skips unchanged writes to the GPU-visible stride table (on by default; ported from Larp's view mirror) |
| `VICTORY_FAST_HEAP=0` | Turns off the fast heap: mimalloc, with arenas above the title's address space, in place of the system heap for the layer's own memory (on by default in release builds; ported from VIctory-xmem's port heap). The launcher's safe retry turns it off |
| `VICTORY_SUBRENDER_WORKERS=5` (or 6, 7) | The title records its lists on eight threads by default (ported from Larp, for this exact build only, by BLAKE3): its per-thread arrays are moved where they have room for more elements and every instruction that addresses them is aimed there, its setters of "every slot" run again for the added ones, and its count becomes 8. Async compute is turned off by the title's own switch (each thread would need a second context). A step that fails leaves the title its five. 5 keeps the title as it is; the launcher's safe retry does |
| `VICTORY_TITLE_HOOKS=0` | Leaves the title's code without Larp's hooks for this build (on by default): its constant buffer uploads allocate on 256 bytes of its transient pool; the two binds of a global block's shared table let one thread rewrite it in a frame while the others wait (without it a draw on one thread could read an entry another thread was rewriting as a null view); and `frame_render_phases_create` holds the title until the host pipelines it queued are made (at most two minutes), so the world does not start while they are. The log line "title hooks:" says what was placed. The launcher's safe retry turns them off |
| `VICTORY_FENCE_WAIT=0` | Leaves the title's fence wait (title+0x4FB0AD0) spinning as it does. On by default with the title hooks: a plain wait checks the value, spins 64 times, then blocks until the fence is set, so a waiting title thread no longer occupies a processor (LarpCity #4477). Other waits go to the original. The log reports how each wait ended |
| `VICTORY_NVPROFILE=0` | Leaves NVIDIA's driver settings alone at the start. NVIDIA's driver keeps the game's compiled shaders in a 512 MB heap by default; the game overflows it and the card is lost (`0x887A0005` device removed, or `0x887A0006`). Driver setting 0x001ABC0F is that heap's size: `victory nv-profile` (from an administrator prompt; the launcher's **Help → Fix NVIDIA crashes** runs it with one Windows prompt, and so do the in-game menu's 1024/2048 choices) sets it to 2048 MB (`--mb 1024` for 1 GB, `--exe <name>` for another program too, `--remove` deletes the "VIctory" profile, `--check` only says whether it still needs raising). Before the first play of each launcher run the launcher checks and, where needed, shows that one prompt itself (as VODKA's launcher does); a refusal never stops the game and is not asked again until the launcher reopens. At each start the engine reads it and, below 2048 MB and not a size someone chose, tries the same write, which needs administrator rights; refused, the log says how. It applies from the next start. Nothing is done without NVIDIA's driver or under Wine. (Earlier builds set 1 GB; `victory nvprofile` still works) |
| `VICTORY_FINALS=0` | Copies streamed resources' memory as before. By default (ported from Larp) the title's streaming pager is hooked (`xmem_pager_writeback_ranges_if_unaliased_q`, replaced, and the two chunk releases, detoured: part of the title hooks): a physical chunk is final from its placement to its release, so a host copy takes its bytes once per placement and then neither asks the write watch about them nor copies them again. A write of ours into such a range (a storage read, a title copy, what shaders wrote put back, memory freed or remapped) ends it first. The frame line "final ranges per frame" counts what was made final, taken once and passed over. The launcher's safe retry turns it off |
| `VICTORY_CBV_ALIGNED=0` | Copies every table's constant buffer at submission as before. By default one that lies on 256 bytes of its host copy (most, with the title hooks) is bound there, as root constant views are: about 23,000 copies a frame of the city were measured before. The frame line "tables' constant buffers per frame bound where they lie" counts them. The launcher's safe retry turns it off |
| `VICTORY_UMEM_ASYNC=1` | With `VICTORY_UMEM=place`, shares title memory in place (planned buffers, shared upload arenas, the large-buffer trial) while submissions are not waited for. What shaders write in place is held as in the air until its submission has run, and its pages count as written then, so other copies refresh them. Launcher: **Share memory without waiting**. Off by default |
| `VICTORY_PLANES=0` | The second presented plane (the interface, Series S) is not composed over the first (on by default) |

### Other switches

| Switch | What it does |
|---|---|
| `--console series-s` | The Series S profile: 1080p output, about 5 ms faster, a softer picture |
| `VICTORY_OUTPUT=1920x1080` | The title renders to that output size itself (Series X profile; about 16 ms less card time) |
| `VICTORY_FRAME_INTERVAL_MS=16.667` | Lets the title go above 30 fps (menus and videos reach 60; the game's clock stays right) |
| `VICTORY_AMBIENT_SETTLE` | How fast light settles after walking indoors (on by default, `250,3`; `0` turns it off) |
| `F10` | The settings menu over the game (from Larp): resolution, frame-rate cap, language, first-person view, the title's own options, mouse and pad options, button prompts. Kept in `settings.ini` and `menu_style.ini` beside the saves |
| `F9` | The performance panel, a see-through card in the top left corner, pressed again for more: compact (the frame rate large and coloured against 20 ms and 33 ms, the frame time, 1% and 0.1% lows; what holds the frame back now: GPU-bound, CPU-bound by the layer's preparing or by the game's threads, capped by the frame limit, stutter while graphics are built, RAM full; a chart of the last 160 frames with 60 and 30 fps lines and hitches marked; tiles of GPU busy, CPU preparing, VRAM and GPU temperature (else game RAM), each with its last 90 s), then full, a second column (the graphics card: name, driver, memory, shader model, DXR tier, mesh shaders, resizable BAR, PCIe link; on NVIDIA, through NVML, live load, temperature and power rings, core and memory clock, fan, P-state, what holds the clock down, PCIe traffic and a chart of clock and heat; where a frame goes as bars against the 20 ms goal and a 90 s chart of GPU and CPU time; memory; pipelines; smoothness; the set-up as chips), then hidden. Painted on a thread of its own; the present only copies it up. Made to be read from a photo of the screen. `VICTORY_PERF_OVERLAY=1` starts compact, `=2` full |
| `VICTORY_CONTROLS=auto` | Mouse and keyboard (Darner's, through Larp). `auto` (default): both work, a pad takes over when used; `mnk`: mouse and keyboard only; `pad`: pads only. Click the window to capture the mouse. Keys in `controls.ini` (`docs/controls.example.ini`, or `VICTORY_CONTROLS_INI=<path>`) or the F10 menu. `VICTORY_MOUSE_SENS`, `VICTORY_MOUSE_INVERT_Y=1`, `VICTORY_WHEEL_SCROLL_INVERT=1` |
| `VICTORY_MOUSE_CAMERA=direct` | The mouse turns the title's camera directly (1:1), not through the right stick (`VICTORY_MOUSE_CAMERA_SENS`) |
| `VICTORY_KEYBOARD_DRIVING=1` | At the wheel: W/S are gas and brake, Shift/Ctrl lean. `VICTORY_VEHICLE_AUTO_CENTER=0` keeps the vehicle camera where you left it |
| `VICTORY_MAP_MOUSE=0` | Turns off the mouse on the world map (click sets a waypoint, drag pans, wheel zooms; `VICTORY_MAP_DRAG_SENS`, `VICTORY_MAP_DRAG_INVERT`, `VICTORY_MAP_WHEEL_INVERT`) |
| `VICTORY_PROMPTS=auto` | Button prompts: `auto` (default) picks key caps for mouse and keyboard, PlayStation symbols for a DualSense or DualShock 4, else Xbox; or `keys`, `playstation`, `xbox` |
| `VICTORY_DS_TRIGGERS=auto` | Sends the game's adaptive-trigger and light-bar effects when a PlayStation controller is connected. Use `0` to disable, `1` to force on, or `2` and `3` for trigger demos. |
| `VICTORY_DS_TRIGGER_STRENGTH=strong` | DualSense adaptive trigger intensity. Choose `medium`, `weak`, or `off` to reduce or release trigger effects. |
| `VICTORY_DS_TOUCHPAD=auto` | PlayStation HID touchpad drags and pinches the map and sends D-pad taps on gameplay swipes. Use `map` for map gestures only, `split` to also send Options from right-half clicks, or `off` for a physical click only. If you installed SDL3 separately, `VICTORY_DUALSENSE=1` selects native HID and XInput. |
| `VICTORY_AUDIO_LOCK=1` | Opt-in Windows audio test. Locks up to 1 GiB of dedicated APU pages. Falls back to ordinary allocations if Windows declines. |
| `VICTORY_OWNERLESS_VIEWS` | Limit on fallback table entries for placed and constant views. Default 1,048,576. `0` restores unbounded retention for diagnostics. |
| `VICTORY_RESIDENCY_PRIORITY=0` | Disables the default Windows high-priority hint for render targets, depth buffers and device-local buffers. |
| `VICTORY_KEPT_MIPS_MB` | Override the idle mip-chain cache limit in MiB. Defaults to 1/24 of the GPU budget, clamped to 128–512 MiB. `0` retires eligible idle mip copies without retaining a cache. |
| `VICTORY_BORDERLESS_EXACT=1` | Covers the whole monitor in borderless mode, the default. Takes precedence over the one-pixel `VICTORY_BORDERLESS_COMPOSED=1` workaround. |
| `VICTORY_ALLOW_NO_RT=1` | Attempts an unsupported run on a GPU that reports no DXR, with hardware RT off. Mesh shader and other GPU requirements still apply. Hardware RT requires DXR tier 1.1. |
| `VICTORY_DS_TRIGGER_RUMBLE`, `VICTORY_DS_LIGHTBAR` | Trigger rumble defaults to vibration. Use `wall` for resistance or `0` to disable scalar trigger rumble. The light bar follows the game unless you set a named color, six hexadecimal digits, or `off`. |
| `VICTORY_DS_RUMBLE_CURVE=0`, `VICTORY_DS_VEHICLE_NOTCH=0` | Disable the DualSense motor curve or R2 throttle notch. Both follow the adaptive-effects setting by default. |
| `VICTORY_WALK_KEY`, `VICTORY_WALK_SCALE` | Hold the configured key to walk. Unbound by default and the stick scale defaults to `0.4`. In `controls.ini`, use `walk` and `walk_scale`. |
| `VICTORY_LMB_MELEE=1`, `VICTORY_ADS_SENS` | Enable left-click melee while unarmed and on foot, or scale mouse sensitivity while aiming a weapon. Defaults are off and `1.0`. |
| `VICTORY_FLIGHT_MOUSE=1`, `VICTORY_STICK_DRAG_RANGE` | Use the mouse for aircraft pitch and roll when `flight_*` keys are bound. Off by default. Stick drags use `left_stick_drag` and `right_stick_drag`, unbound by default, with a range of 400 mouse counts. |
| `VICTORY_VEHICLE_AUTO_CENTER=auto` | Holds the vehicle camera free for 1.5 seconds after mouse motion. Defaults to `1` for stock behavior. Set `0` to disable auto-centering. |
| `VICTORY_FIRST_PERSON=1` | The title's first-person view (F7 or the menu switch it too) |
| `VICTORY_RESOLUTION`, `VICTORY_FRAME_RATE`, `VICTORY_LANGUAGE` | Override the saved resolution, frame-rate cap and language at startup. The cap accepts a whole number from 1 to 1000. Use `ru` to select Russian. |
| `VICTORY_NO_MODS=1` | Turns off the mod loader: every `.dll` and `.asi` in `mods\` beside the program, its parent folder's `mods\`, and `%LOCALAPPDATA%\victory\mods` is loaded before the title starts, after a `winmm.dll` beside the program. `VICTORY_HOST_NAME=<name>.exe` shows the program under that name while they load |
| `VICTORY_TRAINER=1` | Shares a page of the pad's buttons with a mod menu (Z-ROX), so its navigation is not given to the title |
| `VICTORY_INPUT_SCRIPT=<path>` | Plays a script of timed pad presses on pad slot 0 (runs nobody plays) |
| `Alt+Enter`, `VICTORY_DISPLAY_MODE=borderless` | Switch borderless mode live with Alt+Enter or F10. At startup, `VICTORY_DISPLAY_MODE=borderless` is an alias for `VICTORY_BORDERLESS=1`. |
| `VICTORY_NO_TEARING=1`, `VICTORY_STRETCH=1` | Disable tearing flags on the native swap chain or fill the client window without preserving the picture's aspect ratio. Both switches default off. |
| `VICTORY_RT_SPARSE=1` | Experimental hardware RT backing. Maps video memory to positions and acceleration-structure buffers as ranges are used. Defaults off. A device without tiled buffer support uses whole buffers. |
| `VICTORY_RT_FAST_TRACE=1` or `all` | Top-level acceleration structures are built with `PREFER_FAST_TRACE` instead of `PREFER_FAST_BUILD` (faster rays, slower builds of the one structure); `all` also bottom levels that are never updated, which VODKA found are 1.47 times larger on NVIDIA. Off by default. In launcher Test 6 |
| `VICTORY_SKIP_EMPTY_LISTS=1` | Skip untouched host command lists while preserving deferred work and queue signals. Defaults off. Detailed GPU timing and frame capture submit every list. |
| `VICTORY_HEAP_FIRST_LANE=0` | On AMD (on by default there): heap indices are read as one value per wave before their handle is made, against the RX 6000 "device removed" seconds into the world (from larp-amd). `1` turns it on elsewhere |
| `VICTORY_HOST_RT=1` | Opt in to DXR 1.1 on RTX or RDNA2+. Seven shaders have translator ray-query rules. Another 57 use compiled Larp AMD replacements for shadows, GI and reflections. Host builds check the layout before updating in place and order builds that overlap GPU memory. The session log identifies missing or refused replacements and dropped console BVH walks. Hardware results are untested. |
| `VICTORY_SHADER_REPLACE` | Uses the compiled `shader-replace` directory beside the executable or in the build tree. The session log names the folder in use. The water-tile and tiled-cascade replacements also load with host RT off. Set a directory to test another build or `0` to disable replacements. |
| `VICTORY_NVIDIA_SHADOW_REPLACE=auto` | Selects the tiled-cascade shadow build. Automatic mode uses `-Od` for NVIDIA Blackwell driver versions 616.00–620.99 and `-O3` elsewhere. Use `1` or `o3`, `od`, or `0` to override. |
| `victory translate <shader archive> --hash <hash> --list` | Prints the program’s runtime translation interface, including user-data dwords, root views and immediate sampler count. |
| `VICTORY_WAVE32_RETRY=0` | On AMD: a shader refused at 64 lanes is no longer tried again with the 32-lane forms tested on NVIDIA |
| `VICTORY_DSP_GAIN=0.5` | The audio DSP's convolutions (reverb, speakers in the world: TVs, phone calls), computed on worker threads (ReVIctory; `VICTORY_DSP_ASYNC=0`, `VICTORY_DSP_THREADS`, Opus likewise `VICTORY_APU_ASYNC=0`, `VICTORY_APU_THREADS`), scaled 0 to 4; `VICTORY_DSP_CONVOLUTION=0` makes them silent as before (`dry`, `samples`, `auto`) |
| `VICTORY_ULTRAWIDE=1` | True Hor+ field of view for 16:10, 21:9 and 32:9 (on by itself for a non-16:9 `VICTORY_OUTPUT`). Below 4K the interface is scaled to the output instead of drawn at 4K size; above 4K (5120x2160) the back-buffer and render-target pools grow (ReVIctory). Use `VICTORY_OUTPUT` for this, not the F10 resolution row as well |
| `VICTORY_SKIP_BINK=intro` | Skips the startup intro movie only (`1` every 4K non-looping movie, `all` menu backgrounds too); launcher: Skip the intro movie |
| `VICTORY_VIGNETTE=0`, `VICTORY_DOF=0` | Turn off the screen-edge vignette and depth of field (F10 switches both live) |
| `VICTORY_HANG_DUMP=20` | A minidump in `dumps` beside the crash log when the frames stop that many seconds (0 off), and on every crash. `VICTORY_DUMP=0` none, `full` whole memory |
| `VICTORY_DS_HAPTICS=auto` | Plays supported game effects through a wired DualSense. Auto starts on controller connection. Use `1` to force it or `0` to disable it. The existing `VICTORY_HAPTICS` switch and umemVI option still apply when this override is unset. `VICTORY_HAPTICS_GAIN_DB` defaults to 8. |
| `VICTORY_RUMBLE_GAIN=2` | PlayStation pads' rumble strength (0.5 to 8, default 1) |
| `VICTORY_AMBIENT=0`, `VICTORY_REFLECT_STANDIN=0` | Turn off the no-RT indirect light and reflection stand-ins (interiors, indoor glass, water; ReVIctory). `VICTORY_AMBIENT_KEYS=1` enables F6/F7 level, F8 crease shade, F9 reset (these keys are taken otherwise) |

## What is different here

In short; the reasons and the measurements are in [docs/findings.md](docs/findings.md).

- **List calls are written down, not carried out, on the title's threads**
  (`VICTORY_THIN`): eight threads of ours translate them.
- **Submissions are prepared by a thread of ours and joined**
  (`VICTORY_ASYNC_SUBMIT`, `VICTORY_JOIN_PARTS`), with what can be spread over
  threads spread across refreshes, compares (AVX2), descriptor records, and landings.
  Overlapping byte ranges and GPU comparison spans are merged in their existing allocations.
- **What shaders wrote comes back beside the write guards**, by the dwords that
  changed, on a thread of its own (`VICTORY_RELAY`, `VICTORY_LAND`).
- **Buffer fills that need bytes still on the card are done on the card**
  (`VICTORY_CARD_STEPS`) instead of waiting for it.
- **The title's writes are caught more cheaply**: one view opened at a fault,
  blocks that rest, places in the title's code that look before they write.
- **Textures are uploaded at submission**, after their bytes were brought up to
  date, on the list's prelude; a slot shows a texture only after its upload ran,
  which also ended a device loss that came every 15 minutes or so.
- **NVIDIA's 32-lane waves**: console programs of 64-lane waves run as two
  halves, with the fixes codec_d's tree made for them on an RTX 5090.
- **Shaders for a GPU profile** (`victory shaders --gpu`): one rule decides
  what the translator is told of the host, for runs and for profiles alike.
- **Boats float**: textures that shaders write and the title's CPU reads go back
  to title memory (from fxceless and Geckomacabre, on by default here).
- **Frame record and replay** with per-pass times and shader variants compared
  turn by turn ([docs/replay.md](docs/replay.md)).

## What comes next

[docs/unified-memory.md](docs/unified-memory.md) is the plan for the layer's
memory: the title's memory used where it lies whenever that costs less than a
copy, in steps that are each a switch and each measured before the next.
`crates/victory-umem` is its core, in safe Rust only; at start the log says
what kind of PC (one memory, a discrete card, a resizable BAR) it takes the
adapter for. Step 1, shadow mode (`VICTORY_UMEM=shadow`), counts the copies,
logs what the plan would save and learns where each is to live; steps 2-4
(`VICTORY_UMEM=place`) put the copies a learned plan names in place or in
the BAR from the next run on (launcher choice 8 makes both runs).

Every change since the merge waits for a run on Windows: the launcher's test
run (choice 4: `-Memory -Census`, ten minutes in the world) on each GPU there
is, and a run without those switches at the same place to compare. Its log
gives the memory the switches free, what shadow mode says the plan would save,
and the census from which the allocator hook (every block the title allocates
and frees told to the layer) and the map of the title's graphics layer are
made.

After that, in order: the allocator hook; placing memory where shadow mode
showed it pays (unified-memory steps 2-4); the title's list recording on
several threads at the engine's level, so the one submitting thread stops
setting the frame; the slowest shaders rewritten for the PC.

## Credits

This is a tree of other people's work with more on top. The history is kept, and
commits taken from elsewhere name the commit and its author.

- **[VIctory](https://github.com/Marvisak/VIctory)** by Marvisak and its
  contributors: the loader, the runtime services, the Direct3D 12 back end and
  the shader recompiler.
- **[fxceless/victory-fork](https://github.com/fxceless/victory-fork)**: the fork
  this one started from, and the people whose pull requests it carries.
- **[DexNom/VIctory](https://github.com/DexNom/VIctory)**: ray tracing fixes,
  cube gradients, sparse textures, the FidelityFX bridge.
- **[Belobug/VIctory-Belobug-AMD](https://github.com/Belobug/VIctory-Belobug-AMD)**:
  the `a-publier` tree merged here, the renderer patches, the ambient light
  idea, pipeline workers, and work by romainhedouin.
- **codec_d** ([cool_fox](https://github.com/codec-d/cool_fox)): the NVIDIA
  Wave32 fixes, the residency budgets, two-plane composition and the RTX
  launcher.
- **[FQY55kai/ZJOU-VICTORY](https://github.com/FQY55kai/ZJOU-VICTORY)**.
- **[myokex/victory-amd](https://github.com/myokex/victory-amd)**: the guard over
  every view of a page (with Spexivus, joroyt and tightfall), and Joshua Odom's
  reads into title memory.
- **Geckomacabre** and **cxy0072019-sketch**: the texture read-back.
- **[VODKA](https://github.com/skuza-oss/vodka)** v0.6.3, v0.7.0 and their Larp
  contributors supplied the streaming allocator, title hook tables, category
  budget policy, water query ABI, shadow range sweep and driver cache scan.
  CGBJ integrates these with its existing UMEM and streamed geometry backing.
- **[XCL](https://github.com/ivall/xcl)** (GPL-2.0-only) was read for how the same
  title behaves under another layer; no code of it is here.
- This fork's changes were made with [Claude Code](https://claude.com/claude-code).

## License

GPL-3.0-or-later, as VIctory. See [LICENSE](LICENSE); the one file that is not
covered is named in [docs/asset-policy.md](docs/asset-policy.md).
