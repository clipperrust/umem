# umemVI tester guide

umemVI runs your own copy of the game on a Windows PC. This guide gets you from download to a first test in about 30 minutes, plus the one-time shader preparation. You don't need any technical knowledge for Parts 1 and 2.

- **Part 1:** set up and play.
- **Part 2:** the automatic stability test. This is the most useful thing you can send.
- **Part 3:** detailed comparisons. Do these only if the developer asks.

umemVI is a test build. Expect bugs, crashes and low frame rates (about 20–30 FPS on fast PCs). Every report helps.

## Part 1. Set up and play

### Step 1. Check your PC

| Part | Works | Notes |
| --- | --- | --- |
| Windows | Windows 10 or 11, 64-bit | |
| Processor | Most from 2015 on (needs AVX2) | A recent 8-core CPU or better gives smoother play |
| Graphics card | NVIDIA RTX 20, 30, 40 or 50 series; AMD Radeon RX 6000, 7000 or 9000 series | GTX 10 and 16 series and older Radeons can't run it (no mesh shaders). Intel Arc currently crashes after the menus |
| Graphics memory (VRAM) | 8 GB minimum, 16 GB or more recommended | Below 16 GB, use the Series S profile (Step 4) |
| System memory (RAM) | 16 GB minimum, 32 GB good, 64 GB best | With 16 GB, turn on **Use less memory** |
| Disk | An SSD for the game files | A hard drive makes textures arrive very late |
| Game files | Your own copy of the game, in one folder | The folder must contain `game_scarlett_master.exe` and `shaders.rpf` |

To check your graphics card and memory, press **Ctrl+Shift+Esc**, open **Performance**, and look at **GPU** (name and "Dedicated GPU memory") and **Memory** (total).

Update your graphics driver first: [NVIDIA](https://www.nvidia.com/Download/index.aspx) or [AMD](https://www.amd.com/en/support/download/drivers.html). Old drivers are the most common cause of crashes at launch.

### Step 2. Install umemVI

1. Download **umemVI-Windows-x64-setup.exe** from the **Assets** list of the release you were given ([GitHub Releases](https://github.com/clipperrust/umem/releases)).
2. Run it. If Windows shows "Windows protected your PC", click **More info → Run anyway**. The test builds are not signed.
3. Keep the suggested location, choose **Simple (recommended)**, and leave **Open umemVI** checked. If Setup installs Microsoft WebView2, let it finish.
4. In umemVI, click **Choose game folder** and pick the folder with `game_scarlett_master.exe` and `shaders.rpf`. If the game is on an external drive, connect it first and keep it connected.

**NVIDIA cards only, once:**

1. Find the umemVI install folder: open the Start menu, right-click **umemVI**, and choose **Open file location**. If that opens a shortcut, right-click it and choose **Open file location** again. Click the address bar and copy the path.
2. Open the Start menu, type **PowerShell**, right-click it and choose **Run as administrator**.
3. Type `cd "`, paste the path, type `"` and press Enter. Then run `.\victory.exe nvprofile`.

It should print `the shader heap setting written` or `is set`. Without this, NVIDIA cards can crash with "device removed".

### Step 3. Prepare the shaders (once, 5–20 minutes)

Click **Prepare graphics** on the home screen and wait for **Shaders are ready**. The PC will be busy while it works. You only need to do this again after a umemVI update. If the game stutters when you reach new places, run it once more after playing, which also prepares what your session used.

### Step 4. Pick settings for your PC

On the home screen, set **Use less memory** and **Keyboard and mouse**. For the rest, click **Settings**, change the settings, then click **Save options**.

| Your PC | Use less memory | Settings → Console profile | Settings → Output resolution |
| --- | --- | --- | --- |
| 16 GB RAM, or 8–12 GB VRAM | **On** | **Series S** | Console default |
| 32 GB RAM and 12–16 GB VRAM | Off | **Series S** | Console default or 1920 × 1080 |
| 32 GB RAM or more and 16 GB VRAM or more | Off | **Series X** | 1920 × 1080 or 2560 × 1440 |

For an ultrawide or 1440p monitor, choose its resolution in **Output resolution** instead of in the game's own menu.

Leave everything else at its default for your first runs. Settings marked **experimental** can make the game less stable.

**Higher frame rates (optional, Series X profile):** turn on **PC upscaling → Quality** and choose **DLSS** (NVIDIA RTX) or **FSR** (any card) as the starting upscaler. **F4** in the game switches between them. Run **Prepare graphics** again after changing the profile or resolution.

### Step 5. Play

Click **Play**. The first start takes a few minutes, and controls stay locked until the shader counter at the top reaches 100%.

| Key | What it does |
| --- | --- |
| **F10** | Settings menu: resolution, frame-rate cap, language, controls, button prompts |
| **F9** | Performance panel: FPS, frame time, memory |
| **F4** | Upscaler menu (DLSS/FSR) when PC upscaling is on |
| **F7** | First-person view |
| **Alt+Enter** | Borderless full screen and back |
| Click the window | Captures the mouse for keyboard and mouse play |

**Controllers:** Xbox controllers work as usual. A PlayStation DualShock 4, DualSense or DualSense Edge works over USB or Bluetooth, with PlayStation button prompts. Close Steam Input and DS4Windows first, or every press counts twice.

For a DualSense exit test, activate an adaptive trigger effect, open the pause menu, and quit normally. Check that both triggers move freely and the motors are quiet. Repeat by disconnecting and reconnecting the controller during a session.

Quit through the game's own menu so the session is saved properly.

### If something goes wrong

| What you see | Try this |
| --- | --- |
| The launcher says the game folder is wrong | Pick the folder that directly contains `game_scarlett_master.exe` and `shaders.rpf`, not a folder above it |
| Nothing happens, or the game closes at launch | Update the graphics driver, restart Windows, then use **Help → Try safer settings** |
| "Device removed", or the screen goes black then the game closes | NVIDIA: do the PowerShell step in Step 2. AMD RX 9000: delete the shader cache (paste `%LOCALAPPDATA%\VIctory\cache` into the File Explorer address bar and delete that folder), then prepare shaders again. Then **Try safer settings** |
| Crashes after 5–10 minutes | You are probably out of memory. Turn **Use less memory** on and use **Series S**. Close the browser and other apps |
| Long stutters in new places | Normal on the first visit. Run **Prepare graphics** again after playing |
| Textures arrive late or blurry | Move the game files to an SSD |
| Keys or buttons do nothing at the start | Wait for the shader counter to reach 100% |
| The mouse doesn't turn the camera | Click inside the game window. Check **Keyboard and mouse** is on |
| Every button press happens twice | Close Steam Input and DS4Windows |
| Very low FPS | Use **Series S**, console default resolution, and leave experimental options off |

For anything else, click **Save report** right after it happens and send it (Part 2, "Send your results").

## Part 2. The automatic stability test

This test finds out which part of umemVI causes crashes. It runs six short sessions one after another, each with a bit more of umemVI turned on, and stops each one by itself. You only have to load your save in each session.

1. Do Steps 1–4 above and make sure **Prepare graphics** has finished.
2. Click **Tester runs** under Tools. Under **Stability (automatic)**, set **Minutes per step** (30 is best, 10 is fine if you're short on time) and click **Run all stability steps**.
3. Each time the game opens, load the same save and play or drive around the open world. Steps 1–3 have no F10 menu or mouse camera, so use a controller there, or let the character stand in a busy street.
4. When a step's time is up, umemVI closes the game and opens the next one. If the game crashes, the next step starts by itself. Click **Stop session** only to end the whole test.
5. When all six steps are done, the launcher shows the results and the path of the table, for example `runs\stability-1765100000.txt`.

The whole test takes about 3 hours at 30 minutes per step, or 1 hour at 10 minutes.

### Send your results

Send these to the developer (a GitHub issue on the release page, or wherever you were invited):

1. The `stability-….txt` table.
2. Your logs and crash files, zipped. Paste `%LOCALAPPDATA%\VIctory` into the File Explorer address bar, then select:
   - the `runs` folder (each session's logs), and
   - inside `data`, the folder that contains `crashes.log` and `dumps` (crash details).

   Right-click the selection and choose **Send to → Compressed (zipped) folder**. Don't include the `cache` folder: it is large and not needed.
3. One line about your PC: CPU, graphics card, VRAM, RAM, Windows version and graphics driver version.
4. Anything you noticed: flicker, missing objects, wrong lighting, stutters or freezes, with where and when.

The reports can contain folder paths from your PC, such as your Windows user name. Look through them before posting publicly if that matters to you.

### Long-session memory, audio, and pipeline checks

1. In **Tester runs**, choose **Record long-session memory and stutter**. Repeat the same open-world route for 60–70 minutes. Note the times of audio crackle, slow frames, or missing textures. Quit normally and save the report.
2. In the session log, check for **ownerless fallback entries**. If the table fills, the kept count should level off while the recycled count rises. Include the log and peak memory in your report.
3. To isolate startup or first-use hitches, record the same shorter route twice with **Record a detailed test**. Use **Prepare graphics** between runs. Keep other settings the same and compare the `ms waiting for pipelines` figures. Note which hitches, if any, repeat at the same locations.
4. If sound crackles under paging pressure, repeat the affected route through **Play** with **Keep audio pages in RAM (test only)** enabled. Save both reports and check for `audio heap pages locked` in the second session log.

## Part 3. Detailed tests (only if the developer asks)

These runs compare one setting at a time. Open **Tester runs** under Tools and pick the named test: the launcher applies the right preset and suggests the report name when you click **Save report**. The tables below also let you set them up by hand.

Rules for every comparison:

- Use the same save, the same 10-minute route, the same profile and the same in-game settings.
- Change only what the test says, then put it back.
- Restart Windows before each recorded run and close other games and heavy apps.
- Click **Save report** before starting the next run.
- Some tests use **Settings → Extra engine switches**: one switch per line. Click **Save options**, and remove the switch after that test.
- Note the installer checksum or the commit named in the release notes, so each report can be matched to its build.

### Hardware ray-tracing comparison

1. Play with your usual settings and take a screenshot where you can see a shadow, indirect light on a wall and a reflection. Save your location and close the game and launcher.
2. Open the launcher settings, turn on **Hardware ray tracing (tester build)** and play again. This sets `VICTORY_HOST_RT=1` for the engine.
3. Use the same save, camera, time of day and graphics settings. Take another screenshot. Look for missing or flickering shadows, black or leaking indirect light, and missing reflections. Note the first place where they differ.
4. Send both session logs, both screenshots, your GPU model and driver version. The RT log should include `shader replacements loaded` and `shader replaced` as effects appear. Include any `shader replacement unavailable`, `shader replacement refused`, `host pipeline refused`, or dropped-dispatch lines. If the game closes early, send that session log too.
5. Turn **Hardware ray tracing (tester build)** off after the comparison.

After the hardware RT run succeeds, use **Test hardware ray tracing with
lower VRAM use** on the same route. Send both reports and note any differences
in lighting or geometry. Measure peak local VRAM and look for `RT tiled buffer
backing` with `enabled=true` and any refused spans.

### Baseline settings

Set these before Test 1 and come back to them after each test. Click **Save options** after any change in Settings.

| Where | Setting | Choose |
| --- | --- | --- |
| Home screen | **Use less memory** | **On** (this is the 16 GB test) |
| Home screen | **Keyboard and mouse** | Your choice, kept the same for every run |
| Settings → Graphics | **Console profile** | **Series S** |
| Settings → Graphics | **Prepare shaders for** | **This PC** |
| Settings → Graphics | **Output resolution** | **Console default** |
| Settings → Graphics | **PC upscaling**, **Frame generation** | **Off** |
| Settings → Graphics | **Ray-traced lighting**, **NVIDIA Wave64 shaders**, **Allow up to 60 FPS** | **Off** |
| Settings → Graphics | **Performance overlay** | Optional; it doesn't change the results |
| Settings → Performance and memory | **Game threads** | **Game default** |
| Settings → Performance and memory | **Unified memory** | **Automatic** |
| Settings → Performance and memory | **Read-only GPU memory** | **Off** |
| Settings → Performance and memory | Every other checkbox (**Renderer patches**, **Reduce GPU waits**, **Wait for GPU submissions**, **Faster small GPU readbacks**, the memory sharing and cache options, **Trace shared memory**, **Check upload memory**, **Keep draw counters on the GPU**, **Texture cache**, **RTX residency preset**, **Reduce graphics cleanup pauses**, **Shorter pauses for new graphics effects**) | **Off** |
| Settings → Diagnostics | **Memory diagnostics**, **Graphics and allocator census**, **Measure GPU passes**, **Allocator tracing**, **Detailed logs** | **Off** |
| Settings | **Extra engine switches** | Empty |

### Test 1. Prepare graphics and check the game opens

1. Open **Prepare graphics** on the home screen. Leave the launcher open until it says **Shaders are ready**. The launcher picks how many shaders to prepare at once from your CPU and free memory, so the PC may be busy for a while.
2. Click **Play**. Load the save you'll use for testing and spend a few minutes in the open world. Check that you can move around and that the scene looks right. Quit through the game menu.
3. Run **Prepare graphics** once more. This builds the graphics pipelines the game used during that session.

The first time you see a new effect or area, the game can still pause briefly while it builds something new. That is expected.

**If something goes wrong:**
- **Preparation fails:** click **Save report** and save `01-graphics-preparation.txt`.
- **The game won't open or load the save:** save `01-startup.txt`.
- **Crash or black screen at launch:** run **Help → Try safer settings** once and save `01-safer-settings.txt`.

### Test 2. Baseline play test

This run is the reference for every comparison that follows.

In **Tools → Tester runs**, the numbered shortcuts are **Test 1 · Startup**,
**Test 2 · Baseline**, and **Test 3 · Streaming**. They apply their own
Series S settings for one run. The home screen's Play preset is for regular
play. Select **Custom settings** before using the manual settings above.

1. Restart Windows and confirm **Use less memory** is on.
2. Select **Tools → Tester runs → Test 2 · Baseline → Start test**.
3. Load your save. Once you can control the character in the open world, start a timer and play for **10 minutes**. Use a route you can repeat, and write down where it starts and ends.
4. Quit through the game menu, click **Save report**, and save `02-baseline.txt`.

**If it crashes or freezes,** save whatever report you can get and note where it happened and how long you had been playing. If the game stays frozen, use **Stop session** in the launcher.

#### Check streaming and stutter

After the baseline, choose **Tools → Tester runs → Check streaming and
stutter**. Repeat the same ten-minute drive from the same save. Use the same
external SSD and leave frame generation off. Drive the route once before
recording either run so both benefit from a warmed cache. Note any short
freeze, late textures, or missing scenery. Quit from the game menu and wait
until the launcher returns before saving the report. Send it with the baseline.

Compare p95 and p99 frame times, the longest sampled pipeline wait, and
storage request and queue delays. The report also shows scratch allocations
and reuses. Use **Tools → Tester runs → Compare reports** and choose the
two saved text reports. It works on the Mac launcher preview with reports
copied from Windows.

Choose from **Tune stutter and streaming** if you want to isolate a change.

| Run | Compare against | What to look for |
| --- | --- | --- |
| Test 4 · Reserve a compiler for gameplay | Test 2 | Shorter pipeline waits and p99 frame intervals |
| Test 5 · Save the graphics cache on exit | Test 2 | Fewer pauses while driving and how long quitting takes |
| Test 6 · Up to two streaming workers | Test 2 and Test 7 | Shorter storage queues and textures arriving on time |
| Test 7 · Up to four streaming workers | Test 2 and Test 6 | Shorter storage queues and textures arriving on time |
| Test 8 · Allocate fresh streaming buffers | Test 2 | Storage latency and peak memory with reuse disabled |
| Test 9 · Remember graphics pipelines | Second Test 9 vs warmed Test 2 | World-entry pause, pipeline waits and p99 frame time |
| Test 10 · Pool streamed geometry on the GPU | Test 2 | Frame times and peak memory on a drive into new blocks and back |
| Test 11 · Read completed GPU results directly | Test 2 on the same water and lighting route | Direct read counts, lighting transitions, trails and boat physics |
| Test 12 · Detect the game drive | Test 2 on the same drive | Archive I/O selected by Windows, storage queue delay and late textures |
| Test 13 · Check NVIDIA object flicker | Warmed Test 2 on the same NVIDIA PC | Black or flickering objects, missing geometry and frame times |
| Test 14 · Skip repeated graphics settings | Warmed Test 2 on the same route | Root constant binds skipped, shader cache reuse, frame times and any missing geometry |
| Test 15 · Prepare memory ranges before GPU submission | Warmed Test 2 on the same route | Submission preparation time, total CPU time summarizing ranges, p95/p99 and late textures |
| Test 16 · Skip unused GPU draw statistics | Keep draw counters on the GPU | Frame times and identical geometry, effects, and characters |
| Test 17 · Share overlapping GPU memory checks | Warmed Test 2 on the same route | Compare passes and pieces per frame, p95/p99, and stale textures or missing objects |

To check shader cache reuse, run **Prepare graphics** twice with the same
settings. Save the second report and compare the `shader cache` summary.
Then record Test 2 and Test 14 on the same warmed route and use **Compare
reports** to see the cached translations and skipped binds during play.

### Other frame-time comparisons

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

### Upscaling and frame generation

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
| 4f | As 4b, plus **Frame generation → NVIDIA DLSS** at **2×**. Verify Windows hardware-accelerated GPU scheduling is on, then drive, open the map, and minimize/restore | `04f-dlss-frame-generation.txt` |

For 4f, send the session report with the `DLSS Frame Generation Streamline swap chain created`,
`DLSS Frame Generation reported its first generated frames`, and
`DLSS Frame Generation interval` lines, or any fallback reason. The F3 performance panel counts rendered frames.
The F9 overlay shows the Streamline-presented rate in parentheses. The DLSS interval log
records both the number of eligible game frames and the number Streamline presented.
On the RTX 4060 the expected selected multiplier is 2×. On an RTX 50 card, repeat at 4× and
check the selected multiplier. Play with FSR Super Resolution once in the same test to check
the shared depth and motion inputs.

Note any smearing, ghosting, flicker, missing frames or blurry HUD. Afterwards, set everything back to the baseline settings and run **Prepare graphics** again.

### Memory sharing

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

### Optional runs

#### Map graphics calls for the native port

After Test 2 succeeds, return to its settings and turn on **Settings →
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

#### Check for duplicate graphics work

In **Settings**, set **Identical pipeline reuse** to **Measure duplicates**.
Use **Record a play test** on the same warmed save and route as Test 2. Save
the report as `17-pipeline-duplicates.txt`. If the report's `ready pipeline
reuse` line shows frequent `exact_matches` relative to `checked`, repeat the
run with **Reuse exact matches** and save `18-pipeline-reuse.txt`. Compare
startup time, stutter, and peak process memory with Test 2. Include any changes
to lighting, objects, or effects in the report. Set the option back to **Off**
after the comparison.

#### Measure GPU passes in the open world

Start from the Test 2 settings. In **Settings → Diagnostics**, turn on
**Measure GPU passes**, save, and use **Play**. Load the same warmed save and
play the usual open-world route for two minutes. Quit through the game menu
and use **Save report** to save `19-gpu-passes.txt`. The `GPU pass cost` lines
rank shader groups by sampled GPU time. `GPU pass sample coverage` shows how
much was timed and how much hit the sample limits. Turn the option back off
before repeating an FPS test.

Send the `GPU pass class cost` lines too. They separate sampled game
commands from the bridge's buffer uploads, memory comparisons and indirect
clamps. The samples cover part of the frame. Start with the largest groups
that recur across samples and compare the full-frame meter separately.

For effects, choose **Measure sun shafts, smoke and fire** under **Tester
runs**. Hold the camera on sunlit haze for 30 seconds, then repeat a fire or
explosion effect several times with smoke near the camera. Note when each
scene started and save the report. This run samples every 60 presents so
short bursts are more likely to appear in the pass report.

#### Check one upload arena

Start from the Test 2 settings and keep **Unified memory** on **Automatic**.
Leave **Wait for GPU submissions** off for the usual async run.
In **Settings → Performance and memory**, turn on **Check upload memory (test only)**.
Save and use **Play** on the same warmed save. Follow the usual route for two
minutes, quit through the game menu, then save `20-upload-feed-check.txt`
using **Save report**.
Send the `upload feed check` lines. They report `close_snapshot_bytes`,
`snapshot_matching_bytes`, `snapshot_mismatched_bytes`, `snapshot_unknown_bytes`,
and reuse before GPU completion. Use separate runs for this check and GPU pass timing.
Turn the option back off after saving the report.

#### Try the live upload feed and memory-aware warmup

After the upload check, run **Try the live upload feed** on the same warmed
route. Send both reports. The live run's `upload feed check` lines show
`live_staged_bytes` and `live_fallback_ranges`. Note any flicker, missing
geometry, freeze, or change in stutter. Then use **Try four live upload
arenas** on the same route and compare coverage and submission time with the
one-arena run. The `arenas` field shows how many suitable upload arenas the
title actually allocated. The report comparison shows how much time was
spent on each snapshot at list close and each upload refresh at submission.
Return to the baseline before
running **Limit graphics warmup when memory is low**. For that run, compare
peak commit and p99 frame time. Include the `speculative pipeline builds
deferred under memory pressure` and `speculative pipeline residency` lines.
Keep **Identical pipeline reuse** off to test release of unused warm results.

#### Engine switches the developer may ask for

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

#### Sharing pipelines and comparing GPU waits

- **Pipeline list:** **Testing tools → Export pipeline list** saves the effects your sessions used. Send the file if asked. **Import pipeline list** loads one from another tester; run **Prepare graphics** afterwards.
- **Compare GPU waits:** the developer will send separate steps for capturing a frame. Recording a frame in the open world can currently end the game, so don't try it without those steps. With a captured frame, **Testing tools → Compare GPU waits** replays it both ways and writes a report and two images to the capture folder. Save the report as `14-compare-gpu-waits.txt` and send the images too.

### What to send back from these tests

- All saved `.txt` reports, with their names unchanged.
- The installer checksum or release commit.
- The save you used and a sentence about the route, including whether each run lasted the full 10 minutes.
- Any stutters, late textures, flicker, missing objects, freezes or crashes, with the place and roughly how far into the run they happened.
- The PC's CPU, GPU, RAM, and Windows page-file setting if you know it.
- The reports can contain folder paths from your PC. Look through them before sharing if that matters to you.
