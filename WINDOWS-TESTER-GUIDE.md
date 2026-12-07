# umemVI Windows tester guide

This guide is for the tester running umemVI on a Windows PC. The main test PC is the RTX 4060 with 16 GB of RAM. Do the tests in order:

- **Tests 1 and 2** are essential.
- **Tests 3 and 4** measure the changes that could make frames faster.
- **Test 5** and the optional runs are worth doing if you have time.

Every run is recorded and saved as a report. You don't need to write down FPS: the reports contain the timings.

Before you start, note the installer's checksum or the commit named in its GitHub release notes, so each report can be matched to its build.

## Rules for every comparison

Open **Tester runs** from the umemVI home screen and choose the check you want to run. The launcher applies its preset for that session and suggests the matching report filename when you select **Save report**. Keep umemVI open between the memory learning and apply runs. The settings below also let you reproduce a test manually.

- **Same conditions:** use the same save, the same 10-minute route, the same console profile and the same game settings.
- **One change per run:** change only what the test says, then put it back before the next test.
- **Fresh start:** restart Windows before each recorded run, and close other games and heavy apps.
- **Save each report:** click **Save report** before starting another run. If a run closes during startup, include the last startup checkpoint shown in the session.
- **Extra engine switches:** some tests use the **Extra engine switches** box at the bottom of Advanced. Type each switch on its own line, click **Save options**, and remove it again after that test.

## Optional hardware ray-tracing comparison

1. Play with your usual settings and take a screenshot where you can see a shadow, indirect light on a wall and a reflection. Save your location and close the game and launcher.
2. Open the launcher settings, turn on **Hardware ray tracing (tester build)** and play again. This sets `VICTORY_HOST_RT=1` for the engine.
3. Use the same save, camera, time of day and graphics settings. Take another screenshot. Look for missing or flickering shadows, black or leaking indirect light, and missing reflections. Note the first place where they differ.
4. Send both session logs, both screenshots, your GPU model and driver version. The RT log should include `shader replacements loaded` and `shader replaced` as effects appear. Include any `shader replacement unavailable`, `shader replacement refused`, `host pipeline refused`, or dropped-dispatch lines. If the game closes early, send that session log too.
5. Turn **Hardware ray tracing (tester build)** off after the comparison.

## Install and choose the game folder

1. Use the setup file supplied for this test. If it was shared as a GitHub release, download **umemVI-Windows-x64-setup.exe** from that release's **Assets** ([GitHub Releases](https://github.com/clipperrust/umem/releases)). Use the release link you were given.
2. Close any running launcher and run the installer. If you’re moving from VIctory Launcher, install umemVI manually and keep your app data if you uninstall the previous launcher.
   - Keep the suggested location.
   - Choose **Simple (recommended)**.
   - Leave **Open umemVI** checked.
   - If Setup installs Microsoft WebView2, let it finish.
3. Connect the external SSD that holds the game and leave it connected while testing.
4. When asked, click **Choose game folder** and pick the folder that contains `game_scarlett_master.exe` and `shaders.rpf`. Keep the game archives in that folder.
5. NVIDIA cards only, once: open the Start menu, type **PowerShell**, choose **Run as administrator**, then run `cd "<the folder umemVI was installed in>"` and `.\victory.exe nvprofile`. It should print `the shader heap setting written` or `is set`. This driver setting is needed by the game on NVIDIA; the game also tries it at each start, but without administrator rights it can only report that it is missing.

**Advanced** on the Simple home screen opens every setting. In the Advanced view the same button is called **Engine settings**, and **Switch to Simple** goes back. This guide uses the Simple view.

## Check a controller

An Xbox controller works as usual.

For a DualShock 4 or DualSense, connect it with a USB data cable or pair it in Windows Bluetooth settings. Steam Input and DS4Windows also present the pad as an Xbox controller, which doubles every press, so close them first. The buttons map like this:

| PlayStation | Acts as |
| --- | --- |
| Cross | A |
| Circle | B |
| Square | X |
| Triangle | Y |
| Options | Menu |
| Share/Create | View |

Also try the D-pad, both sticks and stick clicks, L1/R1, and a light press on L2/R2.

If anything behaves differently, send the controller model, whether it was USB or Bluetooth, the button pressed, and what happened.

## Baseline settings

Set these before Test 1 and come back to them after each test. Click **Save options** after any change in Advanced.

| Where | Setting | Choose |
| --- | --- | --- |
| Home screen | **Use less memory** | **On** (this is the 16 GB test) |
| Home screen | **Keyboard and mouse** | Your choice, kept the same for every run |
| Advanced → Graphics | **Console profile** | **Series S** |
| Advanced → Graphics | **Prepare shaders for** | **This PC** |
| Advanced → Graphics | **Output resolution** | **Console default** |
| Advanced → Graphics | **PC upscaling**, **Frame generation** | **Off** |
| Advanced → Graphics | **Ray-traced lighting**, **NVIDIA Wave64 shaders**, **Allow up to 60 FPS** | **Off** |
| Advanced → Graphics | **Performance overlay** | Optional; it doesn't change the results |
| Advanced → Performance and memory | **Game threads** | **Game default** |
| Advanced → Performance and memory | **Unified memory** | **Automatic** |
| Advanced → Performance and memory | **Read-only GPU memory** | **Off** |
| Advanced → Performance and memory | Every other checkbox (**Renderer patches**, **Reduce GPU waits**, **Wait for GPU submissions**, **Faster small GPU readbacks**, the memory sharing and cache options, **Trace shared memory**, **Check upload memory**, **Keep draw counters on the GPU**, **Texture cache**, **RTX residency preset**, **Reduce graphics cleanup pauses**, **Shorter pauses for new graphics effects**) | **Off** |
| Advanced → Diagnostics | **Memory diagnostics**, **Graphics and allocator census**, **Measure GPU passes**, **Allocator tracing**, **Detailed logs** | **Off** |
| Advanced | **Extra engine switches** | Empty |

## Test 1. Prepare graphics and check the game opens

1. Open **Help & tests → Prepare graphics** (**Prepare shaders** in the Advanced view). Leave the launcher open until it says **Shaders are ready**. The launcher picks how many shaders to prepare at once from your CPU and free memory, so the PC may be busy for a while.
2. Click **Play**. Load the save you'll use for testing and spend a few minutes in the open world. Check that you can move around and that the scene looks right. Quit through the game menu.
3. Run **Prepare graphics** once more. This builds the graphics pipelines the game used during that session.

The first time you see a new effect or area, the game can still pause briefly while it builds something new. That is expected.

**If something goes wrong:**
- **Preparation fails:** click **Save report** and save `01-graphics-preparation.txt`.
- **The game won't open or load the save:** save `01-startup.txt`.
- **Crash or black screen at launch:** run **Help & tests → Try safer settings** once and save `01-safer-settings.txt`.

## Test 2. Baseline play test

This run is the reference for every comparison that follows.

1. Restart Windows and confirm **Use less memory** is on.
2. Select **Help & tests → Record a play test → Start play test**. **Record a memory test** on the Advanced home screen starts the same test.
3. Load your save. Once you can control the character in the open world, start a timer and play for **10 minutes**. Use a route you can repeat, and write down where it starts and ends.
4. Quit through the game menu, click **Save report**, and save `02-baseline.txt`.

**If it crashes or freezes,** save whatever report you can get and note where it happened and how long you had been playing. If the game stays frozen, use **Stop session** in the launcher.

## Test 3. Faster frames

Each row is one recorded run of the Test 2 route with **one** change from the baseline. Start with the first three rows; they are the most likely to help.

| # | Change from the baseline | Report |
| --- | --- | --- |
| 3a | **Game threads → Spread across CPU cores** | `03a-threads-spread.txt` |
| 3b | **Game threads → Let Windows place threads** | `03b-threads-free.txt` |
| 3c | **Reduce GPU waits (experimental)** on | `03c-gpu-waits.txt` |
| 3d | **Renderer patches** on. Repeat Test 1's **Prepare graphics** first | `03d-renderer-patches.txt` |
| 3e | **Read-only GPU memory → Verify (first test)** | `03e-readonly-verify.txt` |
| 3f | Only if 3e's report shows no mismatches: **Read-only GPU memory → Optimize (experimental)** | `03f-readonly-optimize.txt` |
| 3g | **Keep draw counters on the GPU** on. Check that geometry and characters look the same | `03g-gpu-draw-counters.txt` |
| 3h | **Extra engine switches:** `VICTORY_INDEX_HEAP_SPANS=0`. This turns *off* a CPU saving that is normally on, so the two runs can be compared | `03h-heap-spans-off.txt` |

Note any visual difference from the baseline, even a small one.

## Test 4. Upscaling and frame generation

These runs use **Series X** at a lower output resolution, so they aren't compared with the Series S baseline. Start with 4a, and compare each run with it.

1. Set **Console profile → Series X** and **Output resolution → 1920 × 1080**, then run **Prepare graphics**.
2. Record each row on the same route.

| # | Settings | Report |
| --- | --- | --- |
| 4a | **PC upscaling** off | `04a-seriesx-1080p.txt` |
| 4b | **PC upscaling → Quality**, **Starting upscaler → DLSS** | `04b-dlss-quality.txt` |
| 4c | **PC upscaling → Quality**, **Starting upscaler → FSR** | `04c-fsr-quality.txt` |
| 4d | As 4c, but **Output resolution → 2560 × 1440** | `04d-fsr-1440p.txt` |
| 4e | As 4c, plus **Frame generation → AMD FSR (experimental)**. Open and close the map and the pause menu, and switch between FSR and DLSS with **F4** | `04e-fsr-frame-generation.txt` |
| 4f | **Frame generation → NVIDIA DLSS capability check**. A short run is enough; it records driver support | `04f-dlss-check.txt` |

Note any smearing, ghosting, flicker, missing frames or blurry HUD. Afterwards, set everything back to the baseline settings and run **Prepare graphics** again.

## Test 5. Memory sharing

These options let the game and the graphics card share memory instead of copying it. They need **Wait for GPU submissions**, which changes frame pacing, so this test has its own reference run (5a).

1. Starting from the baseline, turn on **Wait for GPU submissions** and save.
2. Record a normal play test and save `05a-wait-reference.txt`.
3. Learn the memory plan: in **Testing tools**, click **Start memory learning run → Start learning**. Play the route and save `05b-umem-learn.txt`.
4. Apply the plan: click **Start apply run** in the session panel and confirm. Play the same route and save `05c-umem-apply.txt`.
5. Set **Unified memory → Learn and apply** and record these runs, turning on one option per run:

| # | Option turned on | Report |
| --- | --- | --- |
| 5d | **Share a large graphics buffer (experimental)**. Keep **Renderer patches** off | `05d-large-buffer.txt` |
| 5e | **Faster small GPU readbacks (experimental)** | `05e-small-readbacks.txt` |

6. Sharing without waiting: turn **Wait for GPU submissions** off, keep **Unified memory → Learn and apply**, and turn on **Share memory without waiting**. Play the same route and save `05f-share-async.txt`. Compare it with the plain baseline (`02-baseline.txt`), not with 5a: it keeps the CPU and GPU overlapping. If the picture breaks or the game stops, note when and send the report.

When finished, turn **Wait for GPU submissions** and **Share memory without waiting** off, set **Unified memory** back to **Automatic**, and save.

7. Title hooks: in the log, check the line that starts `title hooks:` (it should say 6 of 6 constant uploads, one writer, held for pipelines yes, streamed chunks final yes), the frame lines `final ranges per frame` and, on the frame lines, `tables' constant buffers per frame bound where they lie`. The first start may pause at the loading screen while shaders are made; that is expected. If the picture shows wrong colours or flickering objects, play once more with `VICTORY_CBV_ALIGNED=0` under **Extra engine switches**, then once with `VICTORY_FINALS=0` instead, and send all three logs.

8. Recording threads: the game now records on eight threads, which Windows places freely. In the log, look for the line that starts `recording threads: 8` (a line saying `the title keeps its 5` means the patch was refused: send the log). To compare, set **Game threads → Console layout**, add `VICTORY_SUBRENDER_WORKERS=5` under **Extra engine switches**, play the same route and save `05g-five-threads.txt`. Compare it with `02-baseline.txt`, then remove the setting and set **Game threads** back to the default.

## Optional runs

### Map graphics calls for the native port

After Test 2 succeeds, return to its settings and turn on **Advanced →
Diagnostics → Graphics and allocator census**. Use **Record a play test**
from the same warmed save and play for at least two minutes in the open world.
Quit through the game menu and use **Save report** to save `native-callers.txt`.
Turn the census back off afterward and use the plain baseline for timing.
Send the full report so the developer has both the title build hash and the
caller samples. The report is sufficient for this test.

Each optional run is one change from the Test 2 baseline:

| Test | Change from the baseline | Report |
| --- | --- | --- |
| Low memory off | Turn **Use less memory** off. If the game keeps freezing, end the run and save the report | `06-low-memory-off.txt` |
| Adaptive memory cache | **Adaptive memory cache (experimental)** on | `07-adaptive-cache.txt` |
| Shader memory early | **Prepare shader memory early (experimental)** on | `08-shader-memory-early.txt` |
| Graphics cleanup | **Reduce graphics cleanup pauses (experimental)** on. Note textures that appear late or pauses that repeat | `09-graphics-cleanup.txt` |
| New effects | **Shorter pauses for new graphics effects (experimental)** on. Note missing objects, effects, lighting or menus, even if they appear later | `10-graphics-effects.txt` |
| Shared memory trace | **Trace shared memory (test only)** on. Measurement only, so it is slower | `11-shared-memory-trace.txt` |
| Allocator run | **Allocator tracing** on. Play at least 10 minutes. Measurement only, so it is slower | `12-allocator.txt` |
| Ray tracing | **Ray-traced lighting (experimental)** on. Play a route with indoor and outdoor parts, and note lighting or geometry changes | `13-ray-tracing.txt` |
| Batch completed command lists | Turn on **Batch completed command lists** and watch for changes in stutter or missing draws | `14-batch-command-lists.txt` |
| Reuse graphics binding lookups | Turn on **Reuse graphics binding lookups** and watch for geometry or texture changes | `15-reuse-bindings.txt` |
| Game streaming workers | Set **Game streaming workers** to **Up to 4** and keep the game on the same external SSD. Note loading delays and textures that arrive late | `16-streaming-workers.txt` |

For slower PCs, **Graphics preparation workers → Up to 2** caps the work
done by **Prepare graphics**. To compare preparation times, use matching
cache states. Leave it at **Automatic** for the baseline.

### Check for duplicate graphics work

In **Advanced**, set **Identical pipeline reuse** to **Measure duplicates**.
Use **Record a play test** on the same warmed save and route as Test 2. Save
the report as `17-pipeline-duplicates.txt`. If the report's `ready pipeline
reuse` line shows frequent `exact_matches` relative to `checked`, repeat the
run with **Reuse exact matches** and save `18-pipeline-reuse.txt`. Compare
startup time, stutter, and peak process memory with Test 2. Include any changes
to lighting, objects, or effects in the report. Set the option back to **Off**
after the comparison.

### Measure GPU passes in the open world

Start from the Test 2 settings. In **Advanced → Diagnostics**, turn on
**Measure GPU passes**, save, and use **Play**. Load the same warmed save and
play the usual open-world route for two minutes. Quit through the game menu
and use **Save report** to save `19-gpu-passes.txt`. The `GPU pass cost` lines
rank shader groups by sampled GPU time. `GPU pass sample coverage` shows how
much was timed and how much hit the sample limits. Turn the option back off
before repeating an FPS test.

### Check one upload arena

Start from the Test 2 settings and keep **Unified memory** on **Automatic**.
In **Advanced → Performance and memory**, turn on **Check upload memory (test only)**.
Save and use **Play** on the same warmed save. Follow the usual route for two
minutes, quit through the game menu, then save `20-upload-feed-check.txt`
using **Save report**.
The `upload feed check` lines report which declared reads and writes touch
the selected arena, when allocations were reused, and how many staged bytes
overlapped known writes. Use separate runs for this check and GPU pass timing.
Turn the option back off after saving the report.

### Engine switches the developer may ask for

Run these only when asked. Each one goes in **Extra engine switches**, alone, for one recorded run of the Test 2 route:

| Switch | What it tries |
| --- | --- |
| `VICTORY_DESCRIPTOR_BITMAP=1` | Faster search for free graphics descriptor slots |
| `VICTORY_DIRECT_INDEX_RANGES=1` | Uploads only the part of each index buffer a draw uses |
| `VICTORY_CARD_COMPARE_RUNS=1` | Fewer GPU passes for checking what shaders changed |
| `VICTORY_SKIP_EMPTY_DISPATCH=1` | Skips compute work that has nothing to do |
| `VICTORY_REMAP_SPANS=1` | Lets texture loading continue while the game rearranges unrelated memory |
| `VICTORY_VRAM_BUDGET_EVENTS=1` | Reacts sooner when graphics memory runs low |
| `VICTORY_DSTORAGE_BACKFILL=1` | Fills idle game-file loading slots sooner |
| `VICTORY_PIPELINE_PIECES=compute` | A different way of creating some compute effects. Note anything missing |

For a GPU cost breakdown, the developer may ask for one run with these two lines together:

```text
VICTORY_ASYNC_QUEUE=plan
VICTORY_CARD_SPANS=1
```

This run is slower than normal, so it is only used for the breakdown.

### Sharing pipelines and comparing GPU waits

- **Pipeline list:** **Testing tools → Export pipeline list** saves the effects your sessions used. Send the file if asked. **Import pipeline list** loads one from another tester; run **Prepare graphics** afterwards.
- **Compare GPU waits:** the developer will send separate steps for capturing a frame. Recording a frame in the open world can currently end the game, so don't try it without those steps. With a captured frame, **Testing tools → Compare GPU waits** replays it both ways and writes a report and two images to the capture folder. Save the report as `14-compare-gpu-waits.txt` and send the images too.

## What to send back

- All saved `.txt` reports, with their names unchanged.
- The installer checksum or release commit.
- The save you used and a sentence about the route, including whether each run lasted the full 10 minutes.
- Any stutters, late textures, flicker, missing objects, freezes or crashes, with the place and roughly how far into the run they happened.
- The PC's CPU, GPU, RAM, and Windows page-file setting if you know it.
- The reports can contain folder paths from your PC. Look through them before sharing if that matters to you.
