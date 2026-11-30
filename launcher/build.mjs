import { execFileSync } from "node:child_process";
import { copyFileSync, mkdirSync, readFileSync, statSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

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
if (args.some((arg) => arg !== "--cross" && arg !== "--crossover")) {
  throw new Error("Usage: node build.mjs [--cross] [--crossover]");
}

if (process.platform !== "win32" && !cross) {
  throw new Error("Build this installer on Windows, or use --cross with cargo-xwin, LLVM and NSIS installed.");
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
const runtimeDir = process.env["VICTORY_UPSCALER_SDK_DIR"];
const runtimeFiles = {
  amd: ["amd_fidelityfx_upscaler_dx12.dll", "amd_fidelityfx_loader_dx12.dll", "amd_fidelityfx_framegeneration_dx12.dll", "LICENSE.txt", "THIRD-PARTY-NOTICES.txt"],
  nvidia: [
    "sl.interposer.dll", "sl.common.dll", "sl.dlss.dll", "nvngx_dlss.dll",
    "sl.dlss_g.dll", "nvngx_dlssg.dll", "sl.reflex.dll", "sl.pcl.dll",
    "LICENSE.txt", "DLSS-LICENSE.txt", "REFLEX-LICENSE.txt", "THIRD-PARTY-NOTICES.txt",
  ],
};
const resources = {};
if (runtimeDir) {
  for (const [vendor, files] of Object.entries(runtimeFiles)) {
    for (const file of files) {
      const source = resolve(runtimeDir, vendor, file);
      if (!statSync(source).isFile()) throw new Error(`Expected Windows SDK runtime file: ${source}`);
      resources[source] = `upscalers/${vendor}/${file}`;
    }
  }
}

run("cargo", [
  ...(cross ? ["xwin"] : []),
  "build", "--locked", "--profile", "diag", "-p", "victory",
  "--features", "diagnostics", "--target", target, "--target-dir", engineTarget,
], repository, engineEnv);
mkdirSync(binaries, { recursive: true });
copyFileSync(
  resolve(engineTarget, target, "diag", "victory.exe"),
  resolve(binaries, `victory-${target}.exe`),
);

run(process.execPath, [tauri, "icon", "icon.svg", "--output", "src-tauri/icons"], launcher);
run(process.execPath, [
  tauri, "build", "--ci", "--target", target, "--config", "windows-bundle.json",
  ...(runtimeDir ? ["--config", JSON.stringify({ bundle: { resources } })] : []),
  ...(crossover ? ["--config", JSON.stringify({
    productName: "VIctory Launcher CrossOver",
    bundle: { windows: { webviewInstallMode: { type: "skip" } } },
  })] : []),
  ...(cross ? ["--runner", "cargo-xwin"] : []),
  "--", "--locked",
], launcher, { ...process.env, CARGO_TARGET_DIR: launcherTarget });

if (crossover) {
  const config = JSON.parse(readFileSync(resolve(launcher, "src-tauri", "tauri.conf.json"), "utf8"));
  const setup = resolve(launcherTarget, target, "release", "bundle", "nsis",
    `VIctory Launcher CrossOver_${config.version}_x64-setup.exe`);
  const output = resolve(repository, "VIctory-CrossOver-Windows-x64-setup.exe");
  copyFileSync(setup, output);
  process.stdout.write(`CrossOver installer: ${output}\n`);
}
