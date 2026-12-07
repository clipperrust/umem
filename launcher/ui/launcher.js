import { mountLaunchArt } from "./launch-art.js";

const invoke = window.__TAURI__?.core?.invoke;
const byId = (id) => document.getElementById(id);
const pauseLaunchArt = mountLaunchArt(byId("launch-art"));
const primary = byId("primary");
const details = byId("details");
const dialog = byId("confirm");
const settings = byId("settings");
const help = byId("help-dialog");
const tester = byId("tester-dialog");
const testerSelect = byId("tester-case");
const testerCases = new Map();
const quickMemory = byId("quick-memory");
const quickInput = byId("quick-input");
const settingsForm = byId("settings-form");
const settingsFields = [...settingsForm.querySelectorAll("[name]")];
const actionNames = {
  play: "Game session", test: "Detailed test", memoryTest: "Play test", prepare: "Preparing graphics",
  memoryLearn: "Memory comparison · Learning", memoryApply: "Memory comparison · Applying",
  pipelineImport: "Pipeline import", pipelineExport: "Pipeline export",
  barrierReplay: "GPU wait comparison",
};

let snapshot;
let viewOverride;
let pending = false;
let readVersion = 0;
let settingsDirty = false;
let update;
let updatePending = false;

function error(message) {
  const notice = byId("error");
  notice.textContent = message;
  notice.hidden = !message;
}

function feedback(message) {
  const notice = byId("feedback");
  notice.textContent = message;
  notice.hidden = !message;
}

function render() {
  const gameReady = Boolean(snapshot?.gameReady);
  const gameFolder = snapshot?.gameFolder;
  const active = Boolean(snapshot?.run && !snapshot.run.outcome);
  pauseLaunchArt(active || pending || Boolean(update?.installing));
  const stopping = active && snapshot.run.stage === "Stopping…";
  const available = Boolean(snapshot?.windows);
  const engineAvailable = available && snapshot.engineReady && !active && !pending && !update?.installing;
  const canRun = engineAvailable && gameReady;
  const canChoose = Boolean(snapshot) && !active && !pending;
  const advancedView = (viewOverride ?? snapshot?.launcherMode) === "advanced";

  let label = "Checking setup";
  let tone = "neutral";
  let instructions = "Choose the folder where you copied your game files. If they’re on an external drive, connect it first.";
  let button = "Choose game folder";
  let symbol = "→";
  let kind = "choose";
  let disabled = !canChoose;
  if (snapshot && !available) {
    label = "Desktop preview";
    instructions = gameFolder
      ? "Your folder is saved. You can try the switches and open Help & tests."
      : "Choose any folder to try the folder picker.";
    if (gameFolder) {
      button = "Change game folder";
    }
  } else if (active) {
    label = snapshot.run.testTitle || actionNames[snapshot.run.action];
    const seq = snapshot.sequence;
    if (seq && !seq.done) label = `Automatic step ${seq.current + 1} of ${seq.steps}: ${label}`;
    tone = "ready";
    instructions = snapshot.run.action === "prepare"
      ? "Leave this window open while umemVI prepares graphics for your PC."
      : snapshot.run.action === "memoryTest"
      ? "Load your save, play for about ten minutes, and quit from the game menu. Then save your report here."
      : snapshot.run.action.startsWith("pipeline")
      ? "umemVI is processing the pipeline list."
      : snapshot.run.action === "barrierReplay"
      ? "umemVI is comparing both wait settings on the saved frame."
      : "The game opens in its own window. Startup can take a few minutes.";
    button = stopping ? "Stopping…" : "Stop session";
    symbol = "■";
    kind = "stop";
    disabled = pending || stopping;
  } else if (gameReady) {
    label = snapshot.engineReady ? "Ready to play" : "Installation needs repair";
    tone = snapshot.engineReady ? "ready" : "attention";
    instructions = snapshot.engineReady
      ? "Press Play to open the game. The first launch may take a few minutes."
      : "Run umemVI Setup again to restore the missing game launcher files.";
    button = "Play";
    symbol = "▶";
    kind = "play";
    disabled = !canRun;
  } else if (snapshot) {
    label = gameFolder ? "Game files missing" : "Game folder needed";
    tone = "attention";
    if (gameFolder) instructions = "Reconnect your game drive or choose the folder again if the files moved.";
  }

  byId("readiness").dataset.tone = tone;
  if (byId("readiness-label").textContent !== label) {
    byId("readiness-label").textContent = label;
  }
  byId("instructions").textContent = instructions;
  byId("primary-label").textContent = button;
  byId("primary-icon").textContent = symbol;
  primary.dataset.kind = kind;
  primary.disabled = disabled;

  const folderPath = byId("folder-path");
  folderPath.textContent = gameFolder || "No folder selected";
  folderPath.title = gameFolder || "";
  byId("change-folder").hidden = !available || !gameReady;
  byId("change-folder").disabled = !canChoose;
  byId("preview-note").hidden = !snapshot || available;
  byId("technical-tools").hidden = !advancedView;
  const switchView = byId("switch-view");
  switchView.hidden = !snapshot;
  switchView.textContent = advancedView ? "Switch to Simple" : "Switch to Advanced";
  switchView.title = "Change views until you close the launcher.";
  switchView.setAttribute("aria-expanded", String(advancedView));
  const shadersMissing = gameReady && !snapshot.shadersReady;
  byId("prepare").disabled = byId("advanced-prepare").disabled = !canRun || !snapshot?.shadersReady;
  byId("prepare-note").textContent = shadersMissing
    ? "The selected folder is missing the graphics files needed for this step."
    : "Do this before playing if the game stutters while loading new areas. It may take several minutes.";
  byId("advanced-prepare-note").textContent = shadersMissing
    ? "The selected folder is missing shaders.rpf."
    : "Build the shaders and saved pipelines before playing.";
  byId("advanced-test").disabled = !canRun;
  byId("test").disabled = !canRun || settingsDirty;
  byId("memory-test").disabled = byId("advanced-memory-test").disabled = !canRun;
  byId("safe-play").disabled = !canRun;
  byId("tester-suite").disabled = !snapshot || active || pending;
  const test = testerCases.get(testerSelect.value);
  const needsLearning = test?.action === "memoryApply" && !snapshot?.guidedComparisonReady;
  byId("tester-start").disabled = !test || !canRun || !snapshot?.shadersReady || needsLearning;
  const sequenceRunning = Boolean(snapshot?.sequence && !snapshot.sequence.done);
  byId("stability-start").disabled = !canRun || !snapshot?.shadersReady || sequenceRunning;
  renderSequence(snapshot?.sequence);
  byId("tester-status").textContent = !test ? "" : !available
    ? "Test runs launch the game on Windows."
    : !gameReady ? "Choose the game folder before starting a test."
    : !snapshot.shadersReady ? "The game folder must contain shaders.rpf."
    : !snapshot.engineReady ? "Install the Windows engine before starting a test."
    : needsLearning ? "Finish Learn a memory plan in Tester runs first."
    : active ? "A session is already running." : "";
  byId("all-logs").disabled = byId("advanced-logs").disabled = !available;
  byId("advanced").textContent = advancedView ? "Engine settings" : "Advanced";
  byId("advanced").disabled = !snapshot || active || pending;
  byId("help").disabled = !snapshot || pending;
  quickMemory.checked = Boolean(snapshot?.lowMemory);
  quickInput.checked = Boolean(snapshot?.keyboardMouse);
  quickMemory.disabled = quickInput.disabled = !canChoose;
  byId("help-report").disabled = !snapshot?.reportReady || pending;
  for (const id of ["memory-learn", "memory-apply", "pipeline-import", "pipeline-export"]) {
    byId(id).disabled = !canRun || settingsDirty;
  }
  if (snapshot?.guidedComparisonReady) byId("memory-apply").disabled = true;
  byId("compare-gpu-waits").disabled = !engineAvailable || settingsDirty;
  byId("memory-apply-setting").hidden = !snapshot?.comparisonReady;

  const session = byId("session");
  session.hidden = !snapshot?.run;
  const continueComparison = byId("continue-comparison");
  continueComparison.hidden = !snapshot?.comparisonReady || snapshot.run?.action !== "memoryLearn";
  continueComparison.disabled = !canRun;
  if (snapshot?.run) {
    const { action, outcome, stage, checkpoint } = snapshot.run;
    session.dataset.outcome = outcome || "running";
    byId("session-title").textContent = snapshot.run.testTitle || actionNames[action];
    const message = outcome === "failed"
      ? stage || "This session ended unexpectedly. Save a report or open Help & tests."
      : outcome === "complete" && action === "memoryTest"
      ? "Test finished. Save the report and send it to the person helping you."
      : stage;
    if (byId("session-status").textContent !== message) {
      byId("session-status").textContent = message;
    }
    const checkpointLabel = byId("session-checkpoint");
    checkpointLabel.hidden = !checkpoint;
    const checkpointMessage = checkpoint ? `Last startup checkpoint · ${checkpoint}` : "";
    if (checkpointLabel.textContent !== checkpointMessage) checkpointLabel.textContent = checkpointMessage;
    byId("save-report").hidden = !snapshot.reportReady;
    byId("save-report").disabled = pending;
  }
}

async function refreshLog() {
  if (!details.open || !snapshot?.run) return;
  const log = byId("log");
  try {
    const text = await invoke("recent_log");
    log.textContent = text || "Waiting for engine output…";
  } catch (failure) {
    log.textContent = String(failure);
  }
}

async function refresh() {
  if (!invoke) {
    error("Open the umemVI desktop app to continue.");
    return;
  }
  const version = ++readVersion;
  try {
    const [next, nextUpdate] = await Promise.all([invoke("status"), invoke("update_status")]);
    if (version !== readVersion) return;
    snapshot = next;
    update = nextUpdate;
    render();
    renderUpdate();
    await refreshLog();
  } catch (failure) {
    error(String(failure));
  }
}

function renderUpdate() {
  if (!update) return;
  const busy = update.busy || updatePending;
  byId("launcher-version").textContent = `v${update.version}`;
  const status = byId("update-status");
  if (status.textContent !== update.message) status.textContent = update.message;
  byId("update-controls").hidden = !update.enabled;
  byId("manual-update").hidden = !snapshot?.windows || update.enabled;
  byId("check-update").disabled = busy;
  const toggle = byId("toggle-automatic-updates");
  toggle.disabled = busy;
  toggle.textContent = update.automatic ? "Turn off automatic updates" : "Turn on automatic updates";
  const notice = byId("update-notice");
  notice.hidden = !update.installing;
  if (notice.textContent !== status.textContent) notice.textContent = status.textContent;
}

async function runUpdateAction(action) {
  if (updatePending || !update?.enabled || update.busy) return;
  const notice = byId("update-error");
  notice.hidden = true;
  updatePending = true;
  renderUpdate();
  try {
    await action();
  } catch (failure) {
    notice.textContent = String(failure);
    notice.hidden = false;
  } finally {
    updatePending = false;
    await refresh();
  }
}

async function perform(command, args) {
  if (pending) return;
  pending = true;
  error("");
  render();
  try {
    return await invoke(command, args);
  } catch (failure) {
    error(String(failure));
  } finally {
    pending = false;
    await refresh();
  }
}

function run(action, safeMode = false) {
  details.open = false;
  byId("log").textContent = "";
  feedback("");
  return perform("start_action", { action, safeMode });
}

async function openTesterSuite() {
  if (!testerCases.size) {
    const groups = await perform("tester_suite");
    if (!groups) return;
    for (const group of groups) {
      const choices = document.createElement("optgroup");
      choices.label = group.title;
      for (const test of group.cases) {
        testerCases.set(test.id, test);
        choices.append(new Option(test.title, test.id));
      }
      testerSelect.append(choices);
    }
  }
  updateTesterCase();
  tester.showModal();
}

function updateTesterCase() {
  byId("tester-instructions").textContent = testerCases.get(testerSelect.value)?.instructions || "";
  render();
}

const stepResults = {
  survived: "survived",
  crashed: "CRASHED",
  endedEarly: "ended early",
  stopped: "stopped",
  notStarted: "did not start",
};

function renderSequence(seq) {
  let box = byId("sequence-results");
  if (!seq) {
    if (box) box.hidden = true;
    return;
  }
  if (!box) {
    box = document.createElement("section");
    box.id = "sequence-results";
    box.setAttribute("aria-live", "polite");
    byId("instructions").after(box);
  }
  box.hidden = false;
  const rows = seq.rows
    .map((r) => `${r.title}: ${stepResults[r.result] || r.result} after ${r.minutes.toFixed(1)} min${r.checkpoint ? ` (last checkpoint: ${r.checkpoint})` : ""}`)
    .join("\n");
  const head = seq.done
    ? `Automatic tests done. Results table: ${seq.summary || "not written"}`
    : `Automatic tests: step ${seq.current + 1} of ${seq.steps}, ${seq.minutes} minutes each.`;
  const text = rows ? `${head}\n${rows}` : head;
  if (box.textContent !== text) {
    box.textContent = text;
    box.style.whiteSpace = "pre-line";
  }
}

function runStabilitySteps() {
  const minutes = Number(byId("stability-minutes").value);
  if (!Number.isInteger(minutes) || minutes < 1 || minutes > 240) {
    feedback("Choose between 1 and 240 minutes per step.");
    return;
  }
  if (tester.open) tester.close();
  details.open = false;
  byId("log").textContent = "";
  feedback("");
  return perform("start_stability_tests", { minutes });
}

function runTesterCase(id) {
  if (tester.open) tester.close();
  details.open = false;
  byId("log").textContent = "";
  feedback("");
  return perform("start_tester_run", { id });
}

function settingsError(message) {
  byId("settings-error").textContent = message;
  byId("settings-error").hidden = !message;
}

function markSettingsDirty() {
  settingsDirty = true;
  render();
}

function updateUpscalingOutputs() {
  const { fsr, output } = settingsForm.elements;
  const unsupported = ["1280x720", "1664x936"];
  for (const option of output.options) {
    option.disabled = Boolean(fsr.value) && unsupported.includes(option.value);
  }
  if (output.selectedOptions[0]?.disabled) output.value = "1920x1080";
}

async function openSettings() {
  if (pending) return;
  pending = true;
  render();
  try {
    const options = await invoke("load_options");
    for (const field of settingsFields) {
      if (field.type === "checkbox") field.checked = options[field.name];
      else field.value = options[field.name];
    }
    if (!options.frameGeneration && options.fsrFrameGeneration) {
      settingsForm.elements.frameGeneration.value = "fsr";
    }
    updateUpscalingOutputs();
    updateGpuWaitOptions();
    settingsDirty = false;
    settingsError("");
    settings.showModal();
  } catch (failure) {
    error(String(failure));
  } finally {
    pending = false;
    render();
  }
}

settingsForm.addEventListener("input", markSettingsDirty);
const { adaptiveSweep, memoryPlan, waitForGpu, lowMemory, umemLargeBuffers, umemResidency } = settingsForm.elements;
function updateGpuWaitOptions() {
  adaptiveSweep.disabled = waitForGpu.checked;
}
umemLargeBuffers.addEventListener("change", () => {
  if (umemLargeBuffers.checked) {
    memoryPlan.value = "place";
    waitForGpu.checked = true;
    updateGpuWaitOptions();
  }
});
waitForGpu.addEventListener("change", updateGpuWaitOptions);
for (const field of [memoryPlan, waitForGpu]) {
  field.addEventListener("change", () => {
    if (memoryPlan.value !== "place" || !waitForGpu.checked) umemLargeBuffers.checked = false;
  });
}
umemResidency.addEventListener("change", () => {
  if (umemResidency.checked) lowMemory.checked = true;
});
settingsForm.elements.fsr.addEventListener("change", () => {
  if (settingsForm.elements.fsr.value) {
    settingsForm.elements.console.value = "series-x";
  }
  updateUpscalingOutputs();
});
settingsForm.elements.output.addEventListener("change", () => {
  if (settingsForm.elements.output.value) {
    settingsForm.elements.console.value = "series-x";
  }
});
settingsForm.addEventListener("submit", async (event) => {
  event.preventDefault();
  if (pending) return;
  pending = true;
  render();
  const options = Object.fromEntries(settingsFields.map((field) => [
    field.name, field.type === "checkbox" ? field.checked : field.value,
  ]));
  settingsError("");
  try {
    await invoke("save_options", { options });
    settingsDirty = false;
    settings.close();
  } catch (failure) {
    settingsError(String(failure));
  } finally {
    pending = false;
    await refresh();
  }
});
for (const button of settingsForm.querySelectorAll("[data-upscaler-folder]")) {
  button.addEventListener("click", async () => {
    if (pending) return;
    pending = true;
    render();
    const dlss = button.dataset.upscalerFolder === "dlss";
    try {
      const path = await invoke("choose_upscaler_folder", { dlss });
      if (path) {
        settingsForm.elements[dlss ? "dlssDir" : "fsrDir"].value = path;
        markSettingsDirty();
      }
    } catch (failure) {
      settingsError(String(failure));
    } finally {
      pending = false;
      render();
    }
  });
}

function confirmAction(title, text, button, callback) {
  byId("confirm-title").textContent = title;
  byId("confirm-text").textContent = text;
  byId("confirm-action").textContent = button;
  dialog.returnValue = "";
  dialog.showModal();
  dialog.addEventListener("close", () => {
    if (dialog.returnValue === "confirm") callback();
  }, { once: true });
}

async function openLogs(latest) {
  error("");
  try {
    await invoke("open_logs", { latest });
  } catch (failure) {
    error(String(failure));
  }
}

primary.addEventListener("click", () => {
  switch (primary.dataset.kind) {
    case "choose": perform("choose_game"); break;
    case "play": run("play"); break;
    case "stop":
      confirmAction("Stop this session?", "If the game is open, quit from its menu first so it can finish saving.", "Stop session", () => perform("stop_action"));
      break;
  }
});
byId("change-folder").addEventListener("click", () => perform("choose_game"));
byId("switch-view").addEventListener("click", () => {
  viewOverride = byId("technical-tools").hidden ? "advanced" : "simple";
  render();
});
byId("advanced").addEventListener("click", openSettings);
byId("settings-cancel").addEventListener("click", () => settings.close());
byId("help").addEventListener("click", () => help.showModal());
byId("tester-suite").addEventListener("click", openTesterSuite);
byId("tester-close").addEventListener("click", () => tester.close());
testerSelect.addEventListener("change", updateTesterCase);
byId("tester-start").addEventListener("click", () => runTesterCase(testerSelect.value));
byId("stability-start").addEventListener("click", runStabilitySteps);
byId("help-close").addEventListener("click", () => help.close());
byId("toggle-automatic-updates").addEventListener("click", () => runUpdateAction(async () => {
  const enabled = !update.automatic;
  await invoke("set_automatic_updates", { enabled });
  if (enabled) await invoke("check_for_update");
}));
byId("check-update").addEventListener("click", () => runUpdateAction(() => invoke("check_for_update")));
byId("open-downloads").addEventListener("click", async () => {
  const notice = byId("update-error");
  notice.hidden = true;
  try {
    await invoke("open_downloads");
  } catch (failure) {
    notice.textContent = String(failure);
    notice.hidden = false;
  }
});
settings.addEventListener("close", () => { settingsDirty = false; render(); });
for (const toggle of [quickMemory, quickInput]) {
  toggle.addEventListener("change", () => perform("save_quick_options", {
    lowMemory: quickMemory.checked,
    keyboardMouse: quickInput.checked,
  }));
}
async function saveReport() {
  if (help.open) help.close();
  feedback("");
  const path = await perform("save_problem_report");
  if (path) feedback(`Report saved. Send this file to the person helping you: ${path}`);
}
byId("save-report").addEventListener("click", saveReport);
byId("help-report").addEventListener("click", saveReport);
byId("safe-play").addEventListener("click", () => {
  help.close();
  run("play", true);
});
byId("memory-learn").addEventListener("click", () => {
  settings.close();
  confirmAction("Start a memory learning run", "Play for about ten minutes, then quit normally. For the apply run, load the same save and visit the same place.", "Start learning", () => run("memoryLearn"));
});
function applyComparison() {
  confirmAction("Apply the memory plan", "Load the same save and visit the same place. Use the logs from both runs to compare results.", "Start apply run", () => {
    if (snapshot?.guidedComparisonReady) return runTesterCase("05c-umem-apply");
    return run("memoryApply");
  });
}
byId("continue-comparison").addEventListener("click", applyComparison);
byId("memory-apply").addEventListener("click", () => {
  settings.close();
  applyComparison();
});
for (const [id, shouldImport] of [["pipeline-import", true], ["pipeline-export", false]]) {
  byId(id).addEventListener("click", () => {
    settings.close();
    perform("transfer_pipeline_list", { import: shouldImport });
  });
}
byId("compare-gpu-waits").addEventListener("click", () => {
  settings.close();
  details.open = false;
  feedback("");
  perform("compare_gpu_waits");
});
byId("prepare").addEventListener("click", () => {
  help.close();
  run("prepare");
});
byId("advanced-prepare").addEventListener("click", () => run("prepare"));
function recordMemoryTest() {
  if (help.open) help.close();
  confirmAction("Record a play test", "Load your save, follow the route you were asked to test for about ten minutes, then quit from the game menu. Come back here to save the report.", "Start play test", () => run("memoryTest"));
}
byId("memory-test").addEventListener("click", recordMemoryTest);
byId("advanced-memory-test").addEventListener("click", recordMemoryTest);
function recordDetailedTest() {
  if (settings.open) settings.close();
  confirmAction("Record a test run", "Play for about ten minutes, then quit the game normally. Use Open session folder to find the logs after the run.", "Start test run", () => run("test"));
}
byId("test").addEventListener("click", recordDetailedTest);
byId("advanced-test").addEventListener("click", recordDetailedTest);
byId("all-logs").addEventListener("click", () => {
  settings.close();
  openLogs(false);
});
byId("advanced-logs").addEventListener("click", () => openLogs(false));
byId("session-logs").addEventListener("click", () => openLogs(true));
details.addEventListener("toggle", refreshLog);

async function poll() {
  await refresh();
  if (invoke) window.setTimeout(poll, 1200);
}
poll();
