import { mountLaunchArt } from "./launch-art.js";

const invoke = window.__TAURI__?.core?.invoke;
const byId = (id) => document.getElementById(id);
const pauseLaunchArt = mountLaunchArt(byId("launch-art"));
const primary = byId("primary");
const details = byId("details");
const dialog = byId("confirm");
const settings = byId("settings");
const help = byId("help-dialog");
const updates = byId("updates-dialog");
const tester = byId("tester-dialog");
const comparison = byId("comparison-dialog");
const testerSelect = byId("tester-case");
const testerSearch = byId("tester-search");
const presetButtons = [...tester.querySelectorAll("[data-preset]")];
const testerCases = new Map();
let testerGroups = [];
const quickMemory = byId("quick-memory");
const quickInput = byId("quick-input");
const quickWindowMode = byId("quick-window-mode");
const playProfile = byId("play-profile");
const settingsForm = byId("settings-form");
const settingsFields = [...settingsForm.querySelectorAll("[name]")];
const settingsSearch = byId("settings-search");
const sectionButtons = [...settingsForm.querySelectorAll("[data-section]")];
const settingsBody = settingsForm.querySelector(".settings-body");
if (navigator.platform.startsWith("Mac")) byId("settings-key").textContent = "⌘ K";
const groups = [...settingsBody.querySelectorAll("[data-category]")].map((field) => ({
  field,
  rows: [...field.querySelectorAll(".settings-grid > .setting, .settings-tools > .setting")].map((row) => ({
    row,
    text: row.textContent.toLowerCase(),
  })),
}));
let section = "basics";
const basicSettings = new Set([
  "console", "output", "borderlessMode", "frameRate", "performanceOverlay",
  "fsr", "frameGeneration", "keyboardMouse", "promptStyle",
]);
const actionNames = {
  play: "Game session", renderingCheck: "Rendering check", test: "Detailed test",
  memoryTest: "Play test", prepare: "Preparing graphics",
  prepareAll: "Preparing all recorded pipelines",
  memoryLearn: "Memory comparison · Learning", memoryApply: "Memory comparison · Applying",
  pipelineImport: "Pipeline import", pipelineExport: "Pipeline export",
  barrierReplay: "GPU wait comparison",
};

let snapshot;
let viewOverride;
let pending = false;
let choosingFolder = false;
let quickDraft;
let profileInfo;
let profileRequest = 0;
let readVersion = 0;
let settingsDirty = false;
let settingsDraft;
let update;
let updatePending = false;
let updateNoticeDismissed = false;

const searchTerms = (value) => value.trim().toLowerCase().split(/\s+/).filter(Boolean);
const matchesSearch = (text, terms) => terms.every((term) => text.includes(term));

function setText(element, text) {
  if (element.textContent !== text) element.textContent = text;
}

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
  pauseLaunchArt(active || pending || Boolean(update?.blocking_launch));
  const stopping = active && snapshot.run.stage === "Stopping…";
  const available = Boolean(snapshot?.windows);
  const engineAvailable = available && snapshot.engineReady && !active && !pending && !update?.blocking_launch;
  const canRun = engineAvailable && gameReady;
  const canChoose = Boolean(snapshot) && !active && !pending && !update?.blocking_launch;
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
      ? "Your folder is saved. You can try the play settings and open Help."
      : "Choose any folder to try the folder picker.";
    if (gameFolder) {
      button = "Change game folder";
    }
  } else if (active) {
    label = snapshot.run.testTitle || actionNames[snapshot.run.action];
    const seq = snapshot.sequence;
    if (seq && !seq.done) label = `Automatic step ${seq.current + 1} of ${seq.steps}: ${label}`;
    tone = "ready";
    instructions = snapshot.run.action === "prepareAll"
      ? "Keep umemVI open until preparation finishes. You can stop and resume later."
      : snapshot.run.action === "prepare"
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
    label = snapshot.engineReady ? "Game folder connected" : "Installation needs repair";
    tone = snapshot.engineReady ? "ready" : "attention";
    instructions = snapshot.engineReady
      ? "Press Play to open the game. The launcher saves a log each time."
      : "Run umemVI Setup again to restore the missing game launcher files.";
    button = "Play";
    symbol = "▶";
    kind = "play";
    disabled = !canRun;
  } else if (snapshot) {
    label = gameFolder ? "Game files missing" : "Game folder needed";
    tone = "attention";
    instructions = gameFolder
      ? "Reconnect your game drive or choose the folder again if the files moved."
      : "Select the folder containing the game executable and shaders.rpf. Connect your external drive first.";
  }
  if (choosingFolder) {
    label = "Opening folder picker";
    if (kind === "choose") button = "Opening folder picker…";
  }

  byId("readiness").dataset.tone = tone;
  setText(byId("readiness-label"), label);
  setText(byId("instructions"), instructions);
  setText(byId("primary-label"), button);
  setText(byId("primary-icon"), symbol);
  primary.dataset.kind = kind;
  primary.disabled = disabled;

  const folderPath = byId("folder-path");
  setText(folderPath, gameFolder || "No folder selected");
  folderPath.title = gameFolder || "";
  byId("change-folder").hidden = !available || !gameReady;
  byId("change-folder").disabled = !canChoose;
  byId("preview-note").hidden = !snapshot || available;
  byId("technical-tools").hidden = !advancedView;
  const switchView = byId("switch-view");
  switchView.hidden = !snapshot;
  setText(switchView, advancedView ? "Hide advanced tools" : "Show advanced tools");
  switchView.setAttribute("aria-expanded", String(advancedView));
  const shadersMissing = gameReady && !snapshot.shadersReady;
  byId("prepare").disabled = byId("home-prepare").disabled = !canRun || !snapshot?.shadersReady;
  byId("prepare-all").disabled = byId("prepare").disabled;
  setText(byId("prepare-note"), shadersMissing
    ? "The selected folder is missing the graphics files needed for this step."
    : "Do this before playing if the game stutters while loading new areas. It may take several minutes.");
  setText(byId("home-prepare-note"), !snapshot ? "Checking your setup…"
    : !available ? "Available on Windows."
    : active ? "Available when this session ends."
    : !gameReady ? "Choose a game folder first."
    : !snapshot.engineReady ? "Reinstall umemVI to restore the engine."
    : shadersMissing ? "The game folder needs shaders.rpf."
    : "Build shaders before you play.");
  byId("advanced-test").disabled = !canRun;
  byId("test").disabled = !canRun || settingsDirty;
  byId("advanced-memory-test").disabled = byId("rendering-check").disabled = !canRun;
  byId("safe-play").disabled = !canRun;
  byId("tester-suite").disabled = !snapshot || active || pending;
  const test = testerCases.get(testerSelect.value);
  const needsLearning = test?.action === "memoryApply" && !snapshot?.guidedComparisonReady;
  byId("tester-start").disabled = !test || !canRun || !snapshot?.shadersReady || needsLearning;
  const sequenceRunning = Boolean(snapshot?.sequence && !snapshot.sequence.done);
  byId("stability-start").disabled = !canRun || !snapshot?.shadersReady || sequenceRunning;
  renderSequence(snapshot?.sequence);
  setText(byId("tester-status"), !test ? "" : !available
    ? "Test runs launch the game on Windows."
    : !gameReady ? "Choose the game folder before starting a test."
    : !snapshot.shadersReady ? "The game folder must contain shaders.rpf."
    : !snapshot.engineReady ? "Install the Windows engine before starting a test."
    : needsLearning ? "Finish Learn a memory plan in Tester runs first."
    : active ? "A session is already running." : "");
  byId("all-logs").disabled = byId("advanced-logs").disabled = byId("home-logs").disabled = !available;
  byId("advanced").disabled = !snapshot || active || pending || Boolean(update?.blocking_launch);
  byId("quick-display").disabled = byId("quick-controls").disabled = byId("advanced").disabled;
  byId("help").disabled = !snapshot || pending;
  byId("open-updates").disabled = !update;
  const selectedProfile = snapshot?.playProfile ?? "custom";
  const managed = selectedProfile !== "custom";
  if (playProfile.value !== selectedProfile) playProfile.value = selectedProfile;
  playProfile.disabled = !canChoose;
  const profile = profileInfo?.selected === selectedProfile ? profileInfo : undefined;
  setText(byId("play-profile-note"), profile
    ? `${selectedProfile === "automatic" && available && profile.label ? `${profile.label}. ` : ""}${profile.description}`
    : selectedProfile === "automatic" && available ? "Checking this PC…" : "");
  const hardwareLabel = byId("play-profile-hardware");
  hardwareLabel.hidden = !profile?.hardware;
  setText(hardwareLabel, profile?.hardware ?? "");
  byId("preset-settings-note").hidden = !managed;
  byId("use-custom-settings").disabled = pending;
  quickMemory.checked = managed
    ? Boolean(profile?.lowMemory ?? (selectedProfile === "lowMemory"))
    : Boolean(quickDraft?.lowMemory ?? snapshot?.lowMemory);
  quickInput.checked = Boolean(quickDraft?.keyboardMouse ?? snapshot?.keyboardMouse);
  const windowMode = quickDraft?.borderlessMode ?? snapshot?.borderlessMode ?? "";
  if (quickWindowMode.value !== windowMode) quickWindowMode.value = windowMode;
  quickMemory.disabled = !canChoose || managed;
  quickInput.disabled = !canChoose;
  quickWindowMode.disabled = !canChoose;
  setText(byId("quick-memory-note"), managed
    ? "Managed by the play preset."
    : "For PCs with 16 GB of RAM. Some textures may load later.");
  byId("help-report").disabled = !snapshot?.reportReady || pending;
  byId("clear-engine-cache").disabled = !engineAvailable;
  for (const id of ["memory-learn", "memory-apply", "pipeline-import", "pipeline-export"]) {
    byId(id).disabled = !canRun || settingsDirty;
  }
  if (snapshot?.guidedComparisonReady) byId("memory-apply").disabled = true;
  byId("compare-gpu-waits").disabled = !engineAvailable || settingsDirty;
  byId("memory-apply-setting").hidden = !snapshot?.comparisonReady;
  byId("settings-save").disabled = !settingsDirty || pending;
  byId("settings-reset").disabled = pending;
  byId("settings-dirty").hidden = !settingsDirty;

  const session = byId("session");
  renderPreparation(snapshot?.run?.preparation);
  session.hidden = !snapshot?.run && !snapshot?.sequence && !snapshot?.reportReady;
  details.hidden = !snapshot?.run;
  const continueComparison = byId("continue-comparison");
  continueComparison.hidden = !snapshot?.comparisonReady || snapshot.run?.action !== "memoryLearn";
  continueComparison.disabled = !canRun;
  if (snapshot?.run) {
    const { action, outcome, stage, checkpoint } = snapshot.run;
    session.dataset.outcome = outcome || "running";
    byId("session-title").textContent = snapshot.run.testTitle || actionNames[action];
    const message = outcome === "failed"
      ? stage || "This session ended unexpectedly. Save a report or open Help."
      : outcome === "complete" && action === "memoryTest"
      ? "Test finished. Save the report and send it to the person helping you."
      : stage;
    setText(byId("session-status"), message);
    const checkpointLabel = byId("session-checkpoint");
    checkpointLabel.hidden = !checkpoint;
    const checkpointMessage = checkpoint ? `Last startup checkpoint · ${checkpoint}` : "";
    if (checkpointLabel.textContent !== checkpointMessage) checkpointLabel.textContent = checkpointMessage;
  } else {
    setText(byId("session-title"), "Last session");
    setText(byId("session-status"), "A report is ready to save.");
    byId("session-checkpoint").hidden = true;
  }
  byId("save-report").hidden = !snapshot?.reportReady;
  byId("save-report").disabled = pending;
}

function renderPreparation(preparation) {
  const panel = byId("preparation-progress");
  panel.hidden = !preparation;
  if (!preparation) return;
  const { completed, total, unit } = preparation;
  const bar = byId("preparation-bar");
  if (total > 0 && completed != null) {
    bar.max = total;
    bar.value = completed;
  } else {
    bar.removeAttribute("value");
  }
  const count = total === 0 ? "No saved pipelines need preparation."
    : total > 0 ? `${metricFormat.format(completed)} of ${metricFormat.format(total)} pipelines processed`
    : completed != null ? `${metricFormat.format(completed)} shaders checked`
    : `Getting ${unit} ready…`;
  setText(byId("preparation-count"), count);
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
    const changedProfile = snapshot?.playProfile !== next.playProfile;
    snapshot = next;
    update = nextUpdate;
    render();
    renderUpdate();
    if (changedProfile) void refreshProfileInfo();
    await refreshLog();
  } catch (failure) {
    error(String(failure));
  }
}

async function refreshProfileInfo() {
  const request = ++profileRequest;
  try {
    const info = await invoke("play_profile_info");
    if (request === profileRequest) profileInfo = info;
  } catch {
    if (request === profileRequest) {
      profileInfo = { selected: snapshot?.playProfile, label: "", description: "Could not preview this preset." };
    }
  }
  if (request === profileRequest) render();
}

function renderUpdate() {
  if (!update) return;
  const busy = update.busy || updatePending;
  setText(byId("launcher-version"), `v${update.version}`);
  byId("update-target").hidden = !update.target_version;
  setText(byId("update-target-version"), update.target_version ? `v${update.target_version}` : "");
  const installedMessage = `Updated to v${update.version}.`;
  const success = byId("update-success");
  success.hidden = !update.installed_by_updater;
  setText(success, update.installed_by_updater ? installedMessage : "");
  const entry = byId("open-updates");
  const manual = snapshot?.windows && !update.enabled;
  entry.dataset.state = update.busy ? "busy" : manual ? "manual" : "idle";
  entry.title = manual ? "Manual downloads" : "";
  const status = byId("update-status");
  if (status.textContent !== update.message) status.textContent = update.message;
  const progress = byId("update-progress");
  byId("update-transfer").hidden = !update.download;
  const percentage = byId("update-percentage");
  percentage.hidden = !update.download?.total;
  if (update.download?.total) {
    progress.max = update.download.total;
    progress.value = update.download.received;
    setText(percentage, `${Math.floor(progress.value / progress.max * 100)}%`);
  } else {
    progress.removeAttribute("value");
  }
  const checked = byId("update-checked");
  checked.hidden = !update.checked_at;
  if (update.checked_at) {
    const time = new Date(update.checked_at * 1000).toLocaleString(undefined, {
      month: "short", day: "numeric", hour: "numeric", minute: "2-digit",
    });
    setText(checked, `Last checked ${time}`);
  }
  byId("update-controls").hidden = !update.enabled;
  byId("manual-update").hidden = !snapshot?.windows;
  byId("cancel-update").hidden = !update.cancellable;
  byId("check-update").disabled = busy;
  setText(byId("check-update"), update.failed ? "Try again" : "Check for updates");
  const openTests = byId("update-tester-runs");
  openTests.hidden = !update.installed_by_updater;
  openTests.disabled = byId("tester-suite").disabled;
  const toggle = byId("toggle-automatic-updates");
  toggle.disabled = busy;
  toggle.textContent = update.automatic ? "Turn off automatic updates" : "Turn on automatic updates";
  const notice = byId("update-notice");
  const showInstalled = update.installed_by_updater && !updateNoticeDismissed && !update.blocking_launch;
  notice.hidden = !update.blocking_launch && !update.failed && !showInstalled;
  notice.dataset.state = showInstalled ? "installed" : update.failed ? "error" : "working";
  setText(byId("update-notice-text"), showInstalled ? installedMessage : update.message);
  setText(byId("update-notice-open"), showInstalled ? "What’s new" : "View update");
  byId("update-notice-dismiss").hidden = !showInstalled;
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
  choosingFolder = command === "choose_game";
  error("");
  render();
  try {
    return await invoke(command, args);
  } catch (failure) {
    error(String(failure));
  } finally {
    pending = false;
    choosingFolder = false;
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
  if (tester.open) return;
  if (!testerCases.size) {
    const catalog = await perform("tester_suite");
    if (!catalog) return;
    testerGroups = catalog;
    for (const group of testerGroups) {
      for (const test of group.cases) {
        testerCases.set(test.id, test);
      }
    }
    for (const button of presetButtons) button.hidden = !testerCases.has(button.dataset.preset);
  }
  filterTests(testerSelect.value || "01-startup");
  updateStabilityEstimate();
  tester.showModal();
}

function filterTests(preferred = testerSelect.value) {
  const terms = searchTerms(testerSearch.value);
  const choices = [];
  for (const group of testerGroups) {
    const options = group.cases.filter((test) => matchesSearch(
      `${group.title} ${test.title} ${test.instructions} ${test.id}`.toLowerCase(), terms));
    if (!options.length) continue;
    const optgroup = document.createElement("optgroup");
    optgroup.label = group.title;
    optgroup.append(...options.map((test) => new Option(test.title, test.id)));
    choices.push(optgroup);
  }
  testerSelect.replaceChildren(...choices);
  if ([...testerSelect.options].some((option) => option.value === preferred)) testerSelect.value = preferred;
  testerSelect.disabled = !choices.length;
  updateTesterCase();
}

function updateTesterCase() {
  setText(byId("tester-instructions"), testerCases.get(testerSelect.value)?.instructions
    || "No matching tests. Clear the search to see every preset.");
  for (const button of presetButtons) button.setAttribute("aria-pressed", String(button.dataset.preset === testerSelect.value));
  render();
}

function updateStabilityEstimate() {
  const input = byId("stability-minutes");
  const steps = testerGroups.filter((group) => group.sequence)
    .reduce((total, group) => total + group.cases.length, 0);
  byId("stability-auto").hidden = steps === 0;
  const estimate = byId("stability-estimate");
  const total = steps * input.valueAsNumber;
  const hours = Math.floor(total / 60);
  const minutes = total % 60;
  const duration = [hours && `${hours} hr`, minutes && `${minutes} min`].filter(Boolean).join(" ");
  setText(estimate, input.validity.valid && steps ? `${steps} steps · About ${duration} plus loading` : "");
}

const stepResults = {
  survived: "survived",
  crashed: "CRASHED",
  endedEarly: "ended early",
  stopped: "stopped",
  notStarted: "did not start",
};

function renderSequence(seq) {
  const box = byId("sequence-results");
  box.hidden = !seq;
  if (!seq) return;
  const rows = seq.rows
    .map((r) => `${r.title}: ${stepResults[r.result] || r.result} after ${r.minutes.toFixed(1)} min${r.checkpoint ? ` (last checkpoint: ${r.checkpoint})` : ""}`)
    .join("\n");
  const head = seq.done
    ? `Automatic tests done. Results table: ${seq.summary || "not written"}`
    : `Automatic tests: step ${seq.current + 1} of ${seq.steps}, ${seq.minutes} minutes each.`;
  setText(box, rows ? `${head}\n${rows}` : head);
}

function runStabilitySteps() {
  const input = byId("stability-minutes");
  if (!input.reportValidity()) return;
  const minutes = input.valueAsNumber;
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

const metricFormat = new Intl.NumberFormat(undefined, { maximumFractionDigits: 2 });

function showComparison(result) {
  const describe = (run) => [run.testerRun || run.filename, run.console, run.result].filter(Boolean).join(" · ");
  setText(byId("comparison-baseline"), describe(result.baseline));
  setText(byId("comparison-candidate"), describe(result.candidate));
  const samples = `${metricFormat.format(result.baseline.intervals)} baseline and ${metricFormat.format(result.candidate.intervals)} comparison frame intervals.`;
  const timingNote = !result.baseline.intervals || !result.candidate.intervals
    ? " Record both runs with a play test to measure slow frames."
    : "";
  const frameGenNote = result.baseline.frameGeneration || result.candidate.frameGeneration
    ? " Frame generation was enabled in at least one report. Compare rendered performance with it off."
    : "";
  const profileNote = result.baseline.console && result.candidate.console && result.baseline.console !== result.candidate.console
    ? " These runs use different console profiles. Check image quality alongside timing."
    : "";
  setText(byId("comparison-samples"), samples + timingNote + frameGenNote + profileNote);
  const number = (value) => value == null ? "—" : metricFormat.format(value);
  const rows = result.metrics.map(({ name, baseline, candidate }) => {
    const row = document.createElement("tr");
    const label = document.createElement("th");
    label.scope = "row";
    label.textContent = name;
    row.append(label);
    const change = baseline > 0 && candidate != null ? (candidate / baseline - 1) * 100 : null;
    for (const value of [number(baseline), number(candidate), change == null ? "—" : `${change > 0 ? "+" : ""}${change.toFixed(1)}%`]) {
      row.insertCell().textContent = value;
    }
    return row;
  });
  byId("comparison-table").hidden = !rows.length;
  byId("comparison-metrics").replaceChildren(...rows);
  setText(byId("comparison-details"), result.details);
  byId("comparison-results").hidden = false;
}

async function pickComparisonReports() {
  const button = byId("comparison-pick");
  const notice = byId("comparison-error");
  button.disabled = true;
  notice.hidden = true;
  try {
    const result = await invoke("compare_play_reports");
    if (result) showComparison(result);
  } catch (failure) {
    setText(notice, String(failure));
    notice.hidden = false;
  } finally {
    button.disabled = false;
  }
}

function settingsError(message) {
  byId("settings-error").textContent = message;
  byId("settings-error").hidden = !message;
}

function markSettingsDirty() {
  settingsDirty = true;
  render();
}

function filterSettings() {
  const terms = searchTerms(settingsSearch.value);
  let matches = 0;
  for (const { field, rows } of groups) {
    const inSection = terms.length > 0 || section === "basics" || section === "all"
      || field.dataset.category === section;
    let visible = 0;
    for (const { row, text } of rows) {
      const matchesRow = terms.length > 0
        ? matchesSearch(text, terms)
        : section !== "basics" || basicSettings.has(row.querySelector("[name]")?.name);
      row.toggleAttribute("data-filtered", !matchesRow);
      if (matchesRow && !row.hidden) visible++;
    }
    field.hidden = !inSection || visible === 0;
    if (inSection) matches += visible;
  }
  for (const button of sectionButtons) {
    button.setAttribute("aria-pressed", String(terms.length === 0 && button.dataset.section === section));
  }
  byId("settings-reset").hidden = terms.length > 0 || !groups.some(({ field }) =>
    field.dataset.category === section && field.querySelector("[name]"));
  const result = byId("settings-results");
  result.hidden = terms.length === 0;
  setText(result, matches === 0 ? "No matching settings."
    : `${matches} matching ${matches === 1 ? "setting" : "settings"}`);
  settingsBody.scrollTop = 0;
}

function resetSettingsFilter() {
  section = "all";
  settingsSearch.value = "";
  filterSettings();
}

function updateUpscalingOutputs() {
  const { fsr, output, frameGeneration, upscaler, dlssFgMultiplier, console: consoleProfile } = settingsForm.elements;
  const upscaling = Boolean(fsr.value);
  if (!upscaling) frameGeneration.value = "";
  frameGeneration.disabled = upscaler.disabled = !upscaling;
  dlssFgMultiplier.disabled = !upscaling || frameGeneration.value !== "dlss";
  for (const option of output.options) {
    option.disabled = upscaling && Boolean(option.value) && !option.hasAttribute("data-upscaling-output");
  }
  if (output.selectedOptions[0]?.disabled) output.value = "1920x1080";
  if (upscaling || output.value) consoleProfile.value = "series-x";
}

function updateControlOptions() {
  const { dualsenseTriggers, dualsenseTriggerStrength, hardwareRayTracing, sparseRayTracing } = settingsForm.elements;
  dualsenseTriggerStrength.disabled = dualsenseTriggers.value === "0";
  sparseRayTracing.disabled = !hardwareRayTracing.checked;
}

function loadSetting(field, options) {
  if (field.type === "checkbox") field.checked = Boolean(options[field.name]);
  else field.value = options[field.name] ?? "";
}

function labelDefaultFrameRate() {
  settingsForm.elements.frameRate.options[0].textContent =
    settingsDraft.fastFrames ? "Launcher default (60 FPS)" : "Launcher default (game settings)";
}

async function openSettings(initialSection = "basics") {
  if (pending || byId("advanced").disabled) return;
  pending = true;
  render();
  try {
    const options = settingsDraft = await invoke("load_options");
    for (const field of settingsFields) {
      loadSetting(field, options);
    }
    if (!options.frameGeneration && options.fsrFrameGeneration) {
      settingsForm.elements.frameGeneration.value = "fsr";
    }
    updateUpscalingOutputs();
    updateGpuWaitOptions();
    updateControlOptions();
    labelDefaultFrameRate();
    settingsDirty = false;
    settingsError("");
    section = initialSection;
    settingsForm.querySelector(".settings-more").open = false;
    settingsSearch.value = "";
    filterSettings();
    settings.showModal();
    settingsSearch.focus();
  } catch (failure) {
    error(String(failure));
  } finally {
    pending = false;
    render();
  }
}

byId("settings-reset").addEventListener("click", async () => {
  const category = groups.find(({ field }) => field.dataset.category === section)?.field;
  if (!category || pending) return;
  pending = true;
  render();
  try {
    const defaults = await invoke("default_options");
    if (!settings.open) return;
    for (const field of category.querySelectorAll("[name]")) loadSetting(field, defaults);
    if (category.dataset.category === "display") {
      settingsDraft.fastFrames = defaults.fastFrames;
      labelDefaultFrameRate();
    }
    updateUpscalingOutputs();
    updateGpuWaitOptions();
    updateControlOptions();
    settingsError("");
    markSettingsDirty();
  } catch (failure) {
    settingsError(String(failure));
  } finally {
    pending = false;
    render();
  }
});

settingsSearch.addEventListener("input", () => {
  filterSettings();
});
settingsSearch.addEventListener("keydown", (event) => {
  if (event.key === "Enter") event.preventDefault();
});
for (const button of sectionButtons) {
  button.addEventListener("click", () => {
    section = button.dataset.section;
    settingsSearch.value = "";
    filterSettings();
  });
}
settingsForm.addEventListener("input", (event) => {
  if (event.target.name) markSettingsDirty();
});
settingsForm.addEventListener("invalid", resetSettingsFilter, true);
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
for (const name of ["fsr", "frameGeneration", "output"]) {
  settingsForm.elements[name].addEventListener("change", updateUpscalingOutputs);
}
for (const name of ["dualsenseTriggers", "hardwareRayTracing"]) {
  settingsForm.elements[name].addEventListener("change", updateControlOptions);
}
settingsForm.addEventListener("submit", async (event) => {
  event.preventDefault();
  if (pending || !settingsDirty) return;
  pending = true;
  render();
  const fields = Object.fromEntries(settingsFields.map((field) => [
    field.name, field.type === "checkbox" ? field.checked : field.value,
  ]));
  const options = { ...settingsDraft, ...fields, fsrFrameGeneration: false };
  settingsError("");
  try {
    await invoke("save_options", { options });
    settingsDirty = false;
    settings.close();
    void refreshProfileInfo();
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
    case "stop": {
      const preparing = ["prepare", "prepareAll"].includes(snapshot?.run?.action);
      confirmAction(
        preparing ? "Stop preparing graphics?" : "Stop this session?",
        preparing ? "Saved pipelines are kept. Start preparation again to continue."
          : "If the game is open, quit from its menu first so it can finish saving.",
        preparing ? "Stop preparation" : "Stop session",
        () => perform("stop_action"),
      );
      break;
    }
  }
});
byId("change-folder").addEventListener("click", () => perform("choose_game"));
byId("switch-view").addEventListener("click", () => {
  viewOverride = byId("technical-tools").hidden ? "advanced" : "simple";
  render();
});
byId("advanced").addEventListener("click", () => openSettings());
byId("use-custom-settings").addEventListener("click", async () => {
  if (pending) return;
  pending = true;
  settingsError("");
  render();
  try {
    await invoke("save_play_profile", { profile: "custom" });
  } catch (failure) {
    settingsError(String(failure));
  } finally {
    pending = false;
    await refresh();
  }
});
byId("quick-display").addEventListener("click", () => openSettings("display"));
byId("quick-controls").addEventListener("click", () => openSettings("controls"));
document.addEventListener("keydown", (event) => {
  if (!(event.ctrlKey || event.metaKey) || event.altKey || event.key.toLowerCase() !== "k"
    || dialog.open || help.open || updates.open || tester.open || comparison.open || byId("advanced").disabled) return;
  event.preventDefault();
  if (settings.open) settingsSearch.focus();
  else openSettings();
});
byId("settings-cancel").addEventListener("click", () => settings.close());
byId("help").addEventListener("click", () => help.showModal());
function openUpdates() {
  if (help.open) help.close();
  updates.showModal();
}
byId("open-updates").addEventListener("click", openUpdates);
byId("help-updates").addEventListener("click", openUpdates);
byId("update-notice-open").addEventListener("click", openUpdates);
byId("update-notice-dismiss").addEventListener("click", () => {
  updateNoticeDismissed = true;
  renderUpdate();
});
byId("updates-close").addEventListener("click", () => updates.close());
byId("update-tester-runs").addEventListener("click", () => {
  updates.close();
  openTesterSuite();
});
byId("tester-suite").addEventListener("click", openTesterSuite);
byId("tester-close").addEventListener("click", () => tester.close());
byId("compare-reports").addEventListener("click", () => {
  tester.close();
  comparison.showModal();
});
byId("comparison-close").addEventListener("click", () => comparison.close());
byId("comparison-pick").addEventListener("click", pickComparisonReports);
testerSearch.addEventListener("input", () => filterTests());
for (const button of presetButtons) {
  button.addEventListener("click", () => {
    testerSearch.value = "";
    filterTests(button.dataset.preset);
  });
}
testerSelect.addEventListener("change", updateTesterCase);
byId("stability-minutes").addEventListener("input", updateStabilityEstimate);
byId("tester-start").addEventListener("click", () => runTesterCase(testerSelect.value));
byId("stability-start").addEventListener("click", runStabilitySteps);
byId("help-close").addEventListener("click", () => help.close());
byId("toggle-automatic-updates").addEventListener("click", () => runUpdateAction(async () => {
  const enabled = !update.automatic;
  await invoke("set_automatic_updates", { enabled });
  if (enabled) await invoke("check_for_update");
}));
byId("check-update").addEventListener("click", () => runUpdateAction(() => invoke("check_for_update")));
async function updateUtility(command) {
  const notice = byId("update-error");
  notice.hidden = true;
  try {
    await invoke(command);
    if (command === "cancel_update_download") await refresh();
  } catch (failure) {
    notice.textContent = String(failure);
    notice.hidden = false;
  }
}
byId("open-downloads").addEventListener("click", () => updateUtility("open_downloads"));
byId("update-release-notes").addEventListener("click", () => updateUtility("open_update_release_notes"));
byId("cancel-update").addEventListener("click", () => updateUtility("cancel_update_download"));
settings.addEventListener("close", () => { settingsDirty = false; render(); });
for (const control of [quickMemory, quickInput, quickWindowMode]) {
  control.addEventListener("change", async () => {
    quickDraft = {
      lowMemory: quickMemory.checked,
      keyboardMouse: quickInput.checked,
      borderlessMode: quickWindowMode.value,
    };
    await perform("save_quick_options", quickDraft);
    quickDraft = undefined;
    render();
  });
}
playProfile.addEventListener("change", () => perform("save_play_profile", { profile: playProfile.value }));
async function saveReport() {
  if (help.open) help.close();
  feedback("");
  const path = await perform("save_problem_report");
  if (path) feedback(`Report saved. Send this file to the person helping you: ${path}`);
}
byId("save-report").addEventListener("click", saveReport);
byId("clear-engine-cache").addEventListener("click", () => {
  help.close();
  confirmAction(
    "Clear graphics cache?",
    "This deletes prepared shaders, pipelines, and other generated engine files. The next preparation or launch will take longer. Your saves and settings are kept.",
    "Clear cache",
    async () => {
      feedback("");
      const count = await perform("clear_engine_cache");
      if (typeof count === "number") {
        feedback(count === 0 ? "The graphics cache is already empty." : "Graphics cache cleared.");
      }
    },
  );
});
byId("help-report").addEventListener("click", saveReport);
byId("fix-nvidia").addEventListener("click", async () => {
  const button = byId("fix-nvidia");
  error("");
  feedback("");
  button.disabled = true;
  try {
    feedback(await invoke("fix_nvidia_crashes"));
  } catch (failure) {
    error(String(failure));
  } finally {
    button.disabled = false;
  }
});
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
byId("home-prepare").addEventListener("click", () => run("prepare"));
byId("prepare-all").addEventListener("click", () => {
  help.close();
  run("prepareAll");
});
function recordMemoryTest() {
  if (help.open) help.close();
  confirmAction("Record a play test", "Load your save, follow the route you were asked to test for about ten minutes, then quit from the game menu. Come back here to save the report.", "Start play test", () => run("memoryTest"));
}
byId("rendering-check").addEventListener("click", () => {
  help.close();
  run("renderingCheck");
});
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
byId("home-logs").addEventListener("click", () => openLogs(false));
byId("session-logs").addEventListener("click", () => openLogs(true));
details.addEventListener("toggle", refreshLog);

async function poll() {
  await refresh();
  if (invoke) window.setTimeout(poll, 1200);
}
poll();
