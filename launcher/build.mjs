import { execFileSync } from "node:child_process";
import { copyFileSync, mkdirSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

const launcher = fileURLToPath(new URL(".", import.meta.url));
const repository = resolve(launcher, "..");
const target = "x86_64-pc-windows-msvc";
const engineTarget = resolve(repository, "target");
const launcherTarget = resolve(launcher, "src-tauri", "target");
const tauri = resolve(launcher, "node_modules", "@tauri-apps", "cli", "tauri.js");
const binaries = resolve(launcher, "src-tauri", "binaries");
const cross = process.argv[2] === "--cross";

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
  ...(cross ? ["--runner", "cargo-xwin"] : []),
  "--", "--locked",
], launcher, { ...process.env, CARGO_TARGET_DIR: launcherTarget });
