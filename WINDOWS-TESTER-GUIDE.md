# VIctory Windows tester guide

Use the **Windows x64 tester installer** on the RTX 4060 PC. Start with Tests 1 and 2. Run Test 3 once the game reaches the open world reliably. Record the installer’s checksum or the commit in its GitHub release notes so the reports can be matched to the build.

## Install and choose the game folder

1. Use the setup file supplied for this test. If it was shared as a GitHub release, open that release and download **VIctory-Windows-x64-setup.exe** from **Assets**. Each release uses the same filename, so use the release link you were given. [GitHub Releases](https://github.com/clipperrust/umem/releases)
2. Close any running copy of VIctory Launcher and run the downloaded installer. Keep the suggested install location, choose **Simple (recommended)**, and leave **Open VIctory Launcher** checked. If Setup needs Microsoft WebView2, let it finish installing.
3. Plug in the external SSD with your game files and leave it connected while testing.
4. If the launcher asks for the game folder, click **Choose game folder**. Pick the folder that contains both `game_scarlett_master.exe` and `shaders.rpf`. Leave the game archives in that folder too.

**Advanced** on the Simple home screen opens all settings. If you use the Advanced view, that button is called **Engine settings**. The steps below use the Simple view.

## Check a PlayStation controller

Plug a DualShock 4 or DualSense into a USB data port with a data cable, or pair it in Windows Bluetooth settings. Start the game and press **Cross** for an on-screen **A** prompt. **Circle** is B, **Square** is X, and **Triangle** is Y. Try the D-pad, both sticks, L1/R1, and a light press on L2/R2. **Options** opens the Xbox Menu action and **Share/Create** activates View. If a control behaves differently, send the controller model, USB or Bluetooth, the button pressed, and what happened.

## Set up the first run

Set these options before preparing graphics. Click **Save options** after any changes in Advanced.

| Where | Setting | What to choose |
| --- | --- | --- |
| Home screen | **Use less memory** | **On** for the 16 GB test |
| Home screen | **Keyboard and mouse** | Your choice. Keep it the same for repeat runs. |
| Advanced | **Console profile** | **Series S** |
| Advanced | **Prepare shaders for** | **This PC** so it uses the RTX 4060’s shader profile |
| Advanced | **Output resolution** | **Console default** |
| Advanced | **PC upscaling**, **Frame generation**, **Ray-traced lighting**, **Allow up to 60 FPS** | **Off** |
| Advanced | **Unified memory** | **Automatic** |
| Advanced | **Trace shared memory** | **Off** for the first test |
| Advanced | **Renderer patches**, **Texture cache**, **RTX residency preset**, **NVIDIA Wave64 shaders** | **Off** for the first test |
| Advanced | **Wait for GPU submissions**, **Faster small GPU readbacks**, **Reduce GPU waits** | **Off** for the first test |
| Advanced | **Reduce graphics cleanup pauses**, **Shorter pauses for new graphics effects** | **Off** for the first test |
| Advanced | **Memory diagnostics**, **Graphics and allocator census**, **Allocator tracing**, **Detailed logs** | **Off**. The recorded play test already gathers the timings and memory data we need. |

Keep **Extra engine switches** blank. Use the same game settings, save, and controls for each comparison run.

## Test 1. Prepare graphics and check the game opens

1. Open **Help & tests → Prepare graphics**. In the Advanced view, use **Prepare shaders**. Leave the launcher open until it reports **Shaders are ready**.
2. Click **Play**. Load the save you’ll use for testing and spend a few minutes in the open world. Check whether you can move around and whether the scene looks right. Quit through the game menu.
3. Run **Prepare graphics** one more time after that short play session. This gives the launcher a chance to prepare graphics pipelines it saw during play.

**Yes, use precompiled shaders.** Prepare graphics builds a shader cache on this PC from your game files. With **This PC** selected, it also prepares graphics pipelines the launcher already knows about. The first time you see a new effect or enter a new area, the game can still pause briefly while it builds a pipeline it hasn’t seen yet.

If preparation fails, click **Save report** and save `01-graphics-preparation.txt`. If the game fails to open or load the save, save `01-startup.txt` before retrying. For a launch crash or blank screen, use **Help & tests → Try safer settings**. This one-time run uses Series S and conservative graphics settings. Save that result separately as `01-safer-settings.txt`.

## Test 2. Record the 16 GB baseline

1. Restart Windows after the warm-up and leave the external SSD connected. Close other games and heavy apps.
2. Open the launcher and confirm **Use less memory** is on.
3. Select **Help & tests → Record a play test → Start play test**. **Record a memory test** on the Advanced home screen starts the same test.
4. Load your save. Once you can control the character in the open world, start a timer and play for **10 minutes**. Pick a route you can repeat from the same save and write down the start and end points.
5. Quit through the game menu. In the launcher, click **Save report** and save it as `02-series-s-low-memory-on.txt`. Save each report before starting another run.

If it crashes or freezes, save the report you can get and write down where it happened and how long you had been playing. If the game stays frozen, use **Stop session** in the launcher.

## Test 3. Check shared upload memory

Run this test after the 16 GB baseline. Play the same route twice to compare learning mode with apply mode. Apply mode uses the learned memory plan and can share some upload memory between the game and GPU.

1. Keep the Test 2 settings. In **Advanced → Performance and memory**, turn on **Wait for GPU submissions** and click **Save options**. Use this setting for both runs so the engine can safely reuse shared upload memory.
2. Open **Advanced** again, scroll to **Testing tools**, and click **Start memory learning run → Start learning**. Load the same save and follow the Test 2 route for 10 minutes. Quit through the game menu. Click **Save report** and save it as `06-umem-learn.txt`.
3. Keep the launcher open, click **Start apply run** in the session panel, and confirm. Load the same save, follow the same route for 10 minutes, and quit normally. Click **Save report** and save it as `07-umem-apply.txt`.
4. Send both reports. The apply report records `shared_arena_bytes` when the engine successfully shares upload memory. That value is the size of the arenas it shared. The timing and memory samples in both reports show how the runs compared.
5. Turn **Wait for GPU submissions** off and save before running another comparison.

### Test the new memory controls

In builds that show the controls below, keep them off for the first recorded play test. Turn on one at a time for comparison runs from the same save. Save each report before starting the next run.

| Advanced setting | How to test it |
| --- | --- |
| **Share a large graphics buffer** | Turn **Renderer patches** off and select **Learn and apply** and **Wait for GPU submissions** for both runs. Record the first run with sharing off and the second with sharing on. |
| **Adaptive memory cache** | Keep **Use less memory** on for both runs. Record one run with adaptive caching off and one with it on. |
| **Prepare shader memory early** | Keep the same graphics settings and route. Record one run with preparation off and one with it on. |
| **Trace shared memory** | Keep the Test 2 settings, leave **Wait for GPU submissions** off, and turn on only this option. Record the same route as a separate play test and save `10-shared-memory-trace.txt`. The report will show how much of the sampled GPU work could be matched to shared memory. |
| **Keep draw counters on the GPU** | Keep the Test 2 settings and enable only this option. Repeat the route and check that geometry and characters look the same. Save `11-gpu-draw-counters.txt`. The log should say `GPU-only indirect budgets recorded` when the experiment runs. |

### Frame generation and ray tracing

Use separate comparisons after the Series S baseline. For frame generation, choose Series X, 1080p output and a PC upscaling quality mode. Prepare graphics and record a run with **Frame generation** off first. Then select **AMD FSR (experimental)**. Repeat the route, open and close the map and pause menu, and change between FSR and DLSS upscaling with F4. Save the report and note any smearing, missing frames, or flicker. **NVIDIA DLSS capability check** records adapter and driver support in a separate run.

For ray tracing, keep frame generation off. Record the same interior and outdoor route with **Ray-traced lighting** off and then on. Save both reports and note any changes to lighting, geometry, or stability. Check the logs for the BVH builder's status before interpreting the screenshot or FPS difference.

## Optional comparisons

Run these after the baseline reaches the open world reliably. The first report is enough if time is limited.

| Test | Change from the baseline | Report name |
| --- | --- | --- |
| Low-memory comparison | Restart Windows, turn **Use less memory** off, and repeat **Record a play test** with the same save and route. Keep the shader and pipeline cache. If the game starts freezing repeatedly, end the run and save the report. | `03-series-s-low-memory-off.txt` |
| Renderer patch comparison | Restore the baseline settings. Turn **Renderer patches** on and save. Repeat **Test 1** with those settings, restart Windows, then record the same 10-minute play test. | `04-series-s-renderer-patches.txt` |
| Detailed troubleshooting | If asked for extra diagnostics, click **Switch to Advanced → Record a detailed test** and repeat the route or reproduce the problem. This mode adds extra logging and memory settings, so use recorded play tests for performance comparisons. | `05-detailed-test.txt` |
| Graphics cleanup | Restore the Test 2 settings. Under **Performance and memory**, turn on **Reduce graphics cleanup pauses** and save. Use **Record a play test** on the same route. Note any textures that appear late or pauses that repeat regularly. | `08-graphics-cleanup.txt` |
| New graphics effects | Restore the Test 2 settings, then turn on **Shorter pauses for new graphics effects** and save. Keep the prepared shader and pipeline cache and record the same route. Note any missing objects, effects, lighting or menus, even if they appear later. | `09-graphics-effects.txt` |

## What to send back

- The saved `.txt` reports, the installer checksum or GitHub release commit, and the name or location of the save you used.
- A sentence about the route and whether you completed all 10 minutes.
- Any stutters, missing textures, flickering, freezes, or crashes. Include the location and time into the run if you remember.
- The CPU model and amount of RAM if you know them. The logs include timing and memory counts, so there’s no need to write down FPS.
