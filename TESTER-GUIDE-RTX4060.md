# Tester guide: RTX 4060, 16 GB RAM

This session answers one question: how fast is the game on your PC, and what holds it back.
It takes about 1½ hours, plus 5–20 minutes of shader preparation.
Send everything listed at the end, even if the game crashes.

## 1. Before you start (once)

1. Update the NVIDIA driver: [nvidia.com/Download](https://www.nvidia.com/Download/index.aspx). Restart Windows.
2. Install the build and run it. If Windows says "Windows protected your PC", click **More info → Run anyway**.
3. Click **Choose game folder** and pick the folder that holds `game_scarlett_master.exe` and `shaders.rpf`.
   The game files should be on an SSD.
4. Click **Help → Fix NVIDIA crashes**. It should say `the shader heap setting written` or `is set`.
   Without this step the game can close with "device removed".
5. Click **Prepare graphics** and wait for **Shaders are ready**.

Pick one save and one 10-minute route through the open world (a busy street plus some driving).
Use the same save and route for every run. Write down where the route starts and ends.

## 2. Settings for every run

On the home screen:

- **Use less memory**: on
- **Keyboard and mouse**: your choice, the same for every run

In **Settings**, then click **Save options**:

| Setting | Choose |
| --- | --- |
| Console profile | **Series S** |
| Output resolution | **Console default** |
| PC upscaling, Frame generation | **Off** |
| Display → Frame-rate cap | **60 FPS** for custom play. Guided Test 2 supplies its own settings |
| Everything marked experimental | **Off**, unless a step below says otherwise |

Close the browser, Discord and other games before each run.

## 3. The runs

Click **Save report** after each run, before starting the next one. Use the report names below.

| # | What to do | Report |
| --- | --- | --- |
| 1 | **Tools → Tester runs → Test 1 · Startup**. Load your save, look around for a few minutes, quit through the game menu. | `01-startup.txt` |
| 2 | Play your route once without recording, so the game's graphics are built. Then run **Prepare graphics** again. | (none) |
| 3 | **Tools → Tester runs → Test 2 · Normal run**. Play the 10-minute route. | `02-baseline.txt` |
| 4 | **Settings → Performance and memory → Performance → Everything (experimental)**. Save, run **Prepare graphics** again, then **Play** the route. This first game is a learning run. | `03-everything-learn.txt` |
| 5 | **Play** the same route again with Everything still on. This is the run that counts. | `04-everything.txt` |
| 6 | Still on Everything: **Settings → Diagnostics → Measure GPU passes** on. Play the route for 2 minutes only. Then turn it back off. | `05-gpu-passes.txt` |
| 7 | **Tools → Tester runs → Only if the developer asks → Measure sky and water for the PC renderer**. Look at the sky in the city, then spend a few minutes near water. | `06-sky-water.txt` |

If runs 4–6 show flicker, holes in the world, black objects or freezes, write down where. Then set **Performance** back to **Safe improvements**, run **Prepare graphics**, and repeat run 5 as `04-safe.txt`.

## 4. Photos of the performance panel (runs 3 and 5)

In the game, press **F9** twice to open the full panel. Take a phone photo of the screen:

- in the busiest street on your route,
- while driving fast,
- whenever the game stutters or slows down.

Press **F9** once more to hide it. The panel costs almost nothing, so leaving it open is fine.

## 5. If something goes wrong

| What you see | Do this |
| --- | --- |
| The game closes with "device removed" | Repeat **Help → Fix NVIDIA crashes**, restart Windows, and try again |
| After choosing New Game or loading a save, the picture is black and audio plays | If the full graphics pass already finished, go straight to **Tester runs → Test 2 · Normal run**. Try the same scene and save the play report. Note whether and when the picture came back. Save the preparation report separately if it shows refused pipelines. Pause performance comparisons until the scene is visible |
| It crashes after 5–10 minutes | Check **Use less memory** is on, close other apps, and note the time it crashed |
| Long pauses in new places | Normal on the first visit. Run **Prepare graphics** after playing |
| Buttons do nothing at first | Wait until the shader counter at the top reaches 100% |
| Every button press happens twice | Close Steam Input and DS4Windows |

After any crash, click **Save report** at once and name it after the run, for example `04-everything-crash.txt`.

If the picture is still wrong after preparation and you have the **Opening scene probe** ZIP, close the game, extract the ZIP, and double-click **Check opening scene.cmd**. Send the **opening-scene-probe.txt** file it creates. The probe uses the graphics state saved by Test 2. It takes a closer look at a few rejected pipelines without opening the game.

## 6. What to send

1. All the `.txt` reports, with their names unchanged.
2. The panel photos.
3. A zip of the logs. Paste `%LOCALAPPDATA%\VIctory` into the File Explorer address bar, select the `runs` folder and,
   inside `data`, the folder with `crashes.log` and `dumps`. Right-click → **Send to → Compressed (zipped) folder**.
   Don't include the `cache` folder (large and not needed).
4. One line about the PC: CPU model, RAM speed, Windows version, NVIDIA driver version.
5. Anything you saw: flicker, missing objects, late textures, stutters or crashes, with where and when.

The reports can contain folder paths with your Windows user name. Check them before posting anywhere public.
