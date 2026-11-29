const invoke = window.__TAURI__?.core?.invoke;
const byId = (id) => document.getElementById(id);
const primary = byId("primary");
const details = byId("details");
const dialog = byId("confirm");
const safeMode = byId("safe-mode");
const actionNames = { play: "Game session", test: "Test run", prepare: "Shader preparation" };

let snapshot;
let pending = false;
let readVersion = 0;
let priorOutcome;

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
  const canChoose = available && !active && !pending;

  let label = "Checking setup";
  let tone = "neutral";
  let instructions = "Choose the folder that contains game_scarlett_master.exe.";
  let button = "Choose game folder";
  let symbol = "→";
  let kind = "choose";
  let disabled = !canChoose;
  if (snapshot && !available) {
    label = "Windows PC required";
    tone = "attention";
    instructions = "Install VIctory Launcher on a Windows 10 or 11 PC to play.";
  } else if (active) {
    label = actionNames[snapshot.run.action];
    tone = "ready";
    instructions = snapshot.run.action === "prepare"
      ? "You can leave this window open while VIctory prepares your shaders."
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
  byId("change-folder").hidden = !gameReady;
  byId("change-folder").disabled = !canChoose;
  byId("prepare").disabled = !canRun || !snapshot?.shadersReady;
  byId("prepare-note").textContent = gameReady && !snapshot.shadersReady
    ? "This folder needs shaders.rpf to prepare shaders."
    : "Prepare game graphics ahead of time to reduce first-run stutter.";
  byId("test").disabled = !canRun;
  safeMode.disabled = !canRun;
  byId("all-logs").disabled = !available;

  const session = byId("session");
  session.hidden = !snapshot?.run;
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
byId("prepare").addEventListener("click", () => run("prepare"));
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
