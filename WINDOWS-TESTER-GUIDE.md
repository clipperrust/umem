# VIctory Windows tester guide

For **VIctory Setup 0.2.5** on the RTX 4060 test PC. Start with the first two tests. A complete first report is enough to begin investigating slow frames and memory use.

## Install and choose the game folder

1. Run `VIctory-Setup-0.2.5-Windows-x64.exe`. Keep the suggested install location, choose **Simple**, and leave **Open VIctory Launcher** checked. If Setup needs Microsoft WebView2, let it finish installing.
2. Plug in the external SSD with your game files and leave it connected while testing.
3. Click **Choose game folder**. Pick the folder that contains both `game_scarlett_master.exe` and `shaders.rpf`. Leave the game archives in that folder too.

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
| Advanced | **PC upscaling**, **FSR frame generation**, **Ray-traced lighting**, **Allow up to 60 FPS** | **Off** |
| Advanced | **Unified memory** | **Automatic** |
| Advanced | **Renderer patches**, **Texture cache**, **RTX residency preset**, **NVIDIA Wave64 shaders** | **Off** for the first test |
| Advanced | **Memory diagnostics**, **Graphics and allocator census**, **Allocator tracing**, **Detailed logs** | **Off**. The recorded play test already gathers the timings and memory data we need. |

Keep **Extra engine switches** blank. Use the same game settings, save, and controls for each comparison run.

## Test 1. Prepare graphics and check the game opens

1. Open **Help & tests → Prepare graphics**. In the Advanced view, use **Prepare shaders**. Leave the launcher open until it reports **Shaders are ready**.
2. Click **Play**. Load the save you’ll use for testing and spend a few minutes in the open world. Check whether you can move around and whether the scene looks right. Quit through the game menu.
3. Run **Prepare graphics** one more time after that short play session. This gives the launcher a chance to prepare graphics pipelines it saw during play.

**Yes, use precompiled shaders.** Prepare graphics builds a shader cache on this PC from your game files. With **This PC** selected, it also prepares graphics pipelines the launcher already knows about. The first time you see a new effect or enter a new area, the game can still pause briefly while it builds a pipeline it hasn’t seen yet.

If preparation fails, click **Save report** and save `01-graphics-preparation.txt`. If the game fails to open or load the save, save `01-startup.txt` before retrying. For a launch crash or blank screen, **Help & tests → Try safer settings** is a one-time retry. Save that result separately as `01-safer-settings.txt`.

## Test 2. Record the 16 GB baseline

1. Restart Windows after the warm-up and leave the external SSD connected. Close other games and heavy apps.
2. Open the launcher and confirm **Use less memory** is on.
3. Select **Help & tests → Record a play test → Start play test**. **Record a memory test** on the Advanced home screen starts the same test.
4. Load your save. Once you can control the character in the open world, start a timer and play for **10 minutes**. Pick a route you can repeat from the same save and write down the start and end points.
5. Quit through the game menu. In the launcher, click **Save report** and save it as `02-series-s-low-memory-on.txt`. Save each report before starting another run.

If it crashes or freezes, save the report you can get and write down where it happened and how long you had been playing. If the game stays frozen, use **Stop session** in the launcher.

## Optional comparisons

Run these after the baseline reaches the open world reliably. The first report is enough if time is limited.

| Test | Change from the baseline | Report name |
| --- | --- | --- |
| Low-memory comparison | Restart Windows, turn **Use less memory** off, and repeat **Record a play test** with the same save and route. Keep the shader and pipeline cache. If the game starts freezing repeatedly, end the run and save the report. | `03-series-s-low-memory-off.txt` |
| Renderer patch comparison | Restore the baseline settings. Turn **Renderer patches** on and save. Repeat **Test 1** with those settings, restart Windows, then record the same 10-minute play test. | `04-series-s-renderer-patches.txt` |
| Detailed troubleshooting | If asked for extra diagnostics, click **Switch to Advanced → Record a detailed test** and repeat the route or reproduce the problem. This mode adds extra logging and memory settings, so use recorded play tests for performance comparisons. | `05-detailed-test.txt` |

### Unified memory comparison

Run this pair if asked to test the engine’s learned memory placement.

1. Keep **Series S**, turn **Use less memory** and **Renderer patches** on, click **Save options**, and repeat **Test 1** if those settings haven’t been warmed up.
2. Open **Advanced**, scroll to **Testing tools**, and click **Start memory learning run**. Play the same save and route for about 10 minutes, then quit normally. Save `06-umem-learn.txt`.
3. Keep the launcher open and click **Start apply run** in the session panel. Repeat the same save and route without changing settings. Quit normally and save `07-umem-apply.txt`.

## What to send back

- The saved `.txt` reports and the name or location of the save you used.
- A sentence about the route and whether you completed all 10 minutes.
- Any stutters, missing textures, flickering, freezes, or crashes. Include the location and time into the run if you remember.
- The CPU model and amount of RAM if you know them. The logs include timing and memory counts, so there’s no need to write down FPS.
