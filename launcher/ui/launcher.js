const invoke = window.__TAURI__?.core?.invoke;
const byId = (id) => document.getElementById(id);
const primary = byId("primary");
const details = byId("details");
const dialog = byId("confirm");
const safeMode = byId("safe-mode");
const settings = byId("settings");
const settingsForm = byId("settings-form");
const settingsFields = [...settingsForm.querySelectorAll("[name]")];
const actionNames = {
  play: "Game session", test: "Test run", memoryTest: "Memory test", prepare: "Shader preparation",
  memoryLearn: "Memory comparison · Learning", memoryApply: "Memory comparison · Applying",
  pipelineImport: "Pipeline import", pipelineExport: "Pipeline export",
};

let snapshot;
let pending = false;
let readVersion = 0;
let priorOutcome;
let settingsDirty = false;

function error(message) {
  const notice = byId("error");
  notice.textContent = message;
  notice.hidden = !message;
}

function render() {
  const gameReady = Boolean(snapshot?.gameReady);
  const gameFolder = snapshot?.gameFolder;
  const active = Boolean(snapshot?.run && !snapshot.run.outcome);
  const stopping = active && snapshot.run.stage === "Stopping…";
  const available = Boolean(snapshot?.windows);
  const canRun = available && snapshot.engineReady && gameReady && !active && !pending;
  const canChoose = Boolean(snapshot) && !active && !pending;

  let label = "Checking setup";
  let tone = "neutral";
  let instructions = "Choose the folder that contains game_scarlett_master.exe.";
  let button = "Choose game folder";
  let symbol = "→";
  let kind = "choose";
  let disabled = !canChoose;
  if (snapshot && !available) {
    label = "Desktop preview";
    instructions = gameFolder
      ? "Your folder is saved. Open Advanced options to try the settings."
      : "Choose any folder to try the picker. You can also open Advanced options.";
    if (gameFolder) {
      button = "Change game folder";
    }
  } else if (active) {
    label = actionNames[snapshot.run.action];
    tone = "ready";
    instructions = snapshot.run.action === "prepare"
      ? "You can leave this window open while VIctory prepares your shaders."
      : snapshot.run.action.startsWith("pipeline")
      ? "VIctory is processing the pipeline list."
      : "The game opens in its own window. Startup can take a few minutes.";
    button = stopping ? "Stopping…" : "Stop session";
    symbol = "■";
    kind = "stop";
    disabled = pending || stopping;
  } else if (gameReady) {
    label = snapshot.engineReady ? "Ready to play" : "Engine missing";
    tone = snapshot.engineReady ? "ready" : "attention";
    instructions = snapshot.engineReady
      ? "Press Play to open the game. The first launch may take a few minutes."
      : "Run the VIctory Launcher setup again to restore the engine.";
    button = safeMode.checked ? "Play in safe mode" : "Play";
    symbol = "▶";
    kind = "play";
    disabled = !canRun;
  } else if (snapshot) {
    label = gameFolder ? "Game files missing" : "Game folder needed";
    tone = "attention";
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
  byId("prepare").disabled = !canRun || !snapshot?.shadersReady;
  byId("prepare-note").textContent = gameReady && !snapshot.shadersReady
    ? "This folder needs shaders.rpf to prepare shaders."
    : "Builds graphics shaders ahead of time to reduce stutter. You can stop it and resume later.";
  byId("test").disabled = !canRun;
  byId("memory-test").disabled = !canRun;
  safeMode.disabled = !canRun;
  byId("all-logs").disabled = !available;
  byId("advanced").disabled = !snapshot || active || pending;
  for (const id of ["memory-learn", "memory-apply", "pipeline-import", "pipeline-export"]) {
    byId(id).disabled = !canRun || settingsDirty;
  }
  byId("memory-apply-setting").hidden = !snapshot?.comparisonReady;

  const session = byId("session");
  session.hidden = !snapshot?.run;
  const continueComparison = byId("continue-comparison");
  continueComparison.hidden = !snapshot?.comparisonReady || snapshot.run?.action !== "memoryLearn";
  continueComparison.disabled = !canRun;
  if (snapshot?.run) {
    const { action, outcome, stage } = snapshot.run;
    session.dataset.outcome = outcome || "running";
    byId("session-title").textContent = actionNames[action];
    if (byId("session-status").textContent !== stage) {
      byId("session-status").textContent = stage;
    }
    if (outcome === "failed" && priorOutcome !== "failed") {
      details.open = true;
    }
    priorOutcome = outcome;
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
    error("Open the VIctory Launcher desktop app to continue.");
    return;
  }
  const version = ++readVersion;
  try {
    const next = await invoke("status");
    if (version !== readVersion) return;
    snapshot = next;
    render();
    await refreshLog();
  } catch (failure) {
    error(String(failure));
  }
}

async function perform(command, args) {
  if (pending) return;
  pending = true;
  error("");
  render();
  try {
    await invoke(command, args);
  } catch (failure) {
    error(String(failure));
  } finally {
    pending = false;
    await refresh();
  }
}

function run(action) {
  details.open = false;
  byId("log").textContent = "";
  return perform("start_action", { action, safeMode: safeMode.checked });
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
    updateUpscalingOutputs();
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
    settings.close();
  } catch (failure) {
    settingsError(String(failure));
  } finally {
    pending = false;
    render();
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
byId("advanced").addEventListener("click", openSettings);
byId("settings-cancel").addEventListener("click", () => settings.close());
byId("memory-learn").addEventListener("click", () => {
  settings.close();
  confirmAction("Start a memory learning run", "Play for about ten minutes, then quit normally. For the apply run, load the same save and visit the same place.", "Start learning", () => run("memoryLearn"));
});
function applyComparison() {
  confirmAction("Apply the memory plan", "Load the same save and visit the same place. Use the logs from both runs to compare results.", "Start apply run", () => run("memoryApply"));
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
byId("prepare").addEventListener("click", () => run("prepare"));
byId("memory-test").addEventListener("click", () => {
  confirmAction("Record a memory test", "Load your save, follow the usual route for about ten minutes, then quit normally. Use Open session folder to share the results.", "Start memory test", () => run("memoryTest"));
});
byId("test").addEventListener("click", () => {
  confirmAction("Record a test run", "Play for about ten minutes, then quit the game normally. Use Open session folder to find the logs after the run.", "Start test run", () => run("test"));
});
byId("all-logs").addEventListener("click", () => openLogs(false));
byId("session-logs").addEventListener("click", () => openLogs(true));
safeMode.addEventListener("change", render);
details.addEventListener("toggle", refreshLog);

async function poll() {
  await refresh();
  if (invoke) window.setTimeout(poll, 1200);
}
poll();
