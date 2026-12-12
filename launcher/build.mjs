import { execFileSync } from "node:child_process";
import { copyFileSync, existsSync, readdirSync, mkdirSync, mkdtempSync, readFileSync, rmSync, statSync } from "node:fs";
import { tmpdir } from "node:os";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { packageRelease } from "./package-release.mjs";

const launcher = fileURLToPath(new URL(".", import.meta.url));
const repository = resolve(launcher, "..");
const target = "x86_64-pc-windows-msvc";
const engineTarget = resolve(repository, "target");
const launcherTarget = resolve(launcher, "src-tauri", "target");
const tauri = resolve(launcher, "node_modules", "@tauri-apps", "cli", "tauri.js");
const binaries = resolve(launcher, "src-tauri", "binaries");
const args = process.argv.slice(2);
const cross = args.includes("--cross");
const crossover = args.includes("--crossover");
const updateRelease = args.includes("--update-release");
const version = process.env["VICTORY_LAUNCHER_VERSION"];
const updaterKey = crossover ? "" : process.env["VICTORY_UPDATER_PUBLIC_KEY"]?.trim();
if (args.some((arg) => !["--cross", "--crossover", "--update-release"].includes(arg)) || (crossover && updateRelease)) {
  throw new Error("Usage: node build.mjs [--cross] [--crossover | --update-release]");
}

if (process.platform !== "win32" && !cross) {
  throw new Error("Build this installer on Windows, or use --cross with cargo-xwin, LLVM and NSIS installed.");
}

if (version && (!/^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/.test(version) || version.split(".").some((part) => Number(part) > 65535))) {
  throw new Error("VICTORY_LAUNCHER_VERSION must be a Windows installer version with three components from 0 to 65535.");
}
if (!crossover && Boolean(updaterKey) !== Boolean(process.env.TAURI_SIGNING_PRIVATE_KEY)) {
  throw new Error("Set both VICTORY_UPDATER_PUBLIC_KEY and TAURI_SIGNING_PRIVATE_KEY to enable signed updates.");
}
if (updateRelease && (!version || !updaterKey)) {
  throw new Error("Set VICTORY_LAUNCHER_VERSION and both signing keys before packaging a local update release.");
}

function run(program, args, cwd, env = process.env) {
  execFileSync(program, args, { cwd, env, stdio: "inherit" });
}

const flags = process.env.CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS ?? "";
const engineEnv = {
  ...process.env,
  CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS: `${flags} -C target-feature=+crt-static`.trim(),
};

// Official Windows redistributables staged by the builder, outside the source tree.
const runtimeFiles = {
  amd: ["amd_fidelityfx_upscaler_dx12.dll", "amd_fidelityfx_loader_dx12.dll", "amd_fidelityfx_framegeneration_dx12.dll", "LICENSE.txt", "THIRD-PARTY-NOTICES.txt"],
  nvidia: [
    "sl.interposer.dll", "sl.common.dll", "sl.dlss.dll", "nvngx_dlss.dll",
    "sl.dlss_g.dll", "nvngx_dlssg.dll", "sl.reflex.dll", "sl.pcl.dll",
    "LICENSE.txt", "DLSS-LICENSE.txt", "REFLEX-LICENSE.txt", "THIRD-PARTY-NOTICES.txt",
  ],
};
function bundleResources(runtimeDir) {
  const resources = {};
  if (!runtimeDir) return resources;
  for (const [vendor, files] of Object.entries(runtimeFiles)) {
    for (const file of files) {
      const source = resolve(runtimeDir, vendor, file);
      if (!statSync(source).isFile()) throw new Error(`Expected Windows SDK runtime file: ${source}`);
      resources[source] = `upscalers/${vendor}/${file}`;
    }
  }
  return resources;
}

// Two engines: the optimized build plays (`victory.exe`, the sidecar), the
// diagnostics build (`victory-diag.exe`) runs tester runs and recordings and
// plays when Settings asks for it. The optimized build translates shaders as
// the diagnostics one does (`victory-shader/diagnostics`), so both share one
// shader cache and one set of prepared pipelines.
run("cargo", [
  ...(cross ? ["xwin"] : []),
  "build", "--locked", "--profile", "diag", "-p", "victory",
  "--features", "diagnostics", "--target", target, "--target-dir", engineTarget,
], repository, engineEnv);
run("cargo", [
  ...(cross ? ["xwin"] : []),
  "build", "--locked", "--release", "-p", "victory",
  "--features", "victory-shader/diagnostics", "--target", target, "--target-dir", engineTarget,
], repository, engineEnv);
mkdirSync(binaries, { recursive: true });
copyFileSync(
  resolve(engineTarget, target, "release", "victory.exe"),
  resolve(binaries, `victory-${target}.exe`),
);
const diagnosticsEngine = resolve(engineTarget, target, "diag", "victory.exe");

let runtimeDir = process.env["VICTORY_UPSCALER_SDK_DIR"];
let temporaryRuntimes;
try {
  if (updateRelease && !runtimeDir) {
    temporaryRuntimes = mkdtempSync(resolve(tmpdir(), "victory-upscalers-"));
    runtimeDir = temporaryRuntimes;
    run(process.platform === "win32" ? "python" : "python3", ["stage-upscalers.py"], launcher, {
      ...process.env, VICTORY_UPSCALER_SDK_DIR: runtimeDir,
    });
  }
  const resources = bundleResources(runtimeDir);
  resources[diagnosticsEngine] = "victory-diag.exe";
  const shaderDir = resolve(engineTarget, "shader-replace");
  const sourceDir = resolve(repository, "shaders", "replace");
  const requireShaders = process.env.VICTORY_REQUIRE_RT_SHADERS === "1";
  for (const source of readdirSync(sourceDir)) {
    const match = /^([a-f0-9]{16}\.compute)\.hlsl$/.exec(source);
    if (!match) continue;
    const stem = match[1];
    const files = [`${stem}.dxil`, `${stem}.views`];
    if (existsSync(resolve(sourceDir, `${stem}.interface`))) {
      files.push(`${stem}.interface`);
    }
    if (stem === "191ecaed66eea3b1.compute") {
      const variant = `nvidia-od/${stem}.dxil`;
      if (requireShaders || existsSync(resolve(shaderDir, variant))) files.push(variant);
    }
    const missing = files.find((file) => {
      const stat = statSync(resolve(shaderDir, file), { throwIfNoEntry: false });
      return !stat?.isFile() || stat.size === 0;
    });
    if (missing) {
      if (requireShaders) throw new Error(`Missing RT replacement file: ${missing}`);
      continue;
    }
    for (const file of files) {
      resources[resolve(shaderDir, file)] = `shader-replace/${file}`;
    }
  }
  run(process.execPath, [tauri, "icon", "icon.svg", "--output", "src-tauri/icons"], launcher);
  run(process.execPath, [
    tauri, "build", "--ci", "--target", target, "--config", "windows-bundle.json",
    ...(version ? ["--config", JSON.stringify({ version })] : []),
    ...(updaterKey ? ["--config", JSON.stringify({
      bundle: { createUpdaterArtifacts: true, windows: { allowDowngrades: false } },
      plugins: { updater: { pubkey: updaterKey, requireSignedVersion: true, windows: { installMode: "passive" } } },
    })] : []),
    ...(Object.keys(resources).length ? ["--config", JSON.stringify({ bundle: { resources } })] : []),
    ...(crossover ? ["--config", JSON.stringify({
      productName: "umemVI CrossOver",
      bundle: { windows: { webviewInstallMode: { type: "skip" } } },
    })] : []),
    ...(cross ? ["--runner", "cargo-xwin"] : []),
    "--", "--locked",
  ], launcher, { ...process.env, CARGO_TARGET_DIR: launcherTarget });
} finally {
  if (temporaryRuntimes) rmSync(temporaryRuntimes, { recursive: true, force: true });
}

const installerDir = resolve(launcherTarget, target, "release", "bundle", "nsis");
if (crossover) {
  const config = JSON.parse(readFileSync(resolve(launcher, "src-tauri", "tauri.conf.json"), "utf8"));
  const setup = resolve(installerDir, `umemVI CrossOver_${version ?? config.version}_x64-setup.exe`);
  const output = resolve(repository, "umemVI-CrossOver-Windows-x64-setup.exe");
  copyFileSync(setup, output);
  process.stdout.write(`CrossOver installer: ${output}\n`);
}
if (updateRelease) {
  const setup = resolve(installerDir, `umemVI_${version}_x64-setup.exe`);
  const output = resolve(installerDir, "upload", version);
  await packageRelease(setup, output, version, updaterKey);
  process.stdout.write(`GitHub release files: ${output}\n`);
  process.stdout.write(`Upload all three files to a prerelease tagged windows-build-manual-${version}.\n`);
}
