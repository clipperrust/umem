import { createHash } from "node:crypto";
import { createReadStream } from "node:fs";
import { copyFile, mkdir, readFile, writeFile } from "node:fs/promises";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

const installerName = "VIctory-Windows-x64-setup.exe";

function minisignFields(encoded) {
  return Buffer.from(encoded, "base64").toString("utf8").split(/\r?\n/);
}

export async function packageRelease(installer, destination, version, publicKey) {
  const signatureFile = `${installer}.sig`;
  if (publicKey) {
    const [, key] = minisignFields(publicKey);
    const [, signature, comment] = minisignFields(await readFile(signatureFile, "utf8"));
    const keyBytes = Buffer.from(key ?? "", "base64");
    const signatureBytes = Buffer.from(signature ?? "", "base64");
    if (keyBytes.length !== 42 || signatureBytes.length !== 74 ||
        !keyBytes.subarray(2, 10).equals(signatureBytes.subarray(2, 10)) ||
        !comment?.trimEnd().split("\t").includes(`version:${version}`)) {
      throw new Error("The updater signature does not match the configured public key or installer version.");
    }
  }

  const hash = createHash("sha256");
  for await (const chunk of createReadStream(installer)) hash.update(chunk);
  await mkdir(destination, { recursive: true });
  await copyFile(installer, resolve(destination, installerName));
  await writeFile(resolve(destination, `${installerName}.sha256`), `${hash.digest("hex")}  ${installerName}\n`);
  if (publicKey) {
    await copyFile(signatureFile, resolve(destination, `launcher-update-${version}.sig`));
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [installer, destination] = process.argv.slice(2);
  const version = process.env.VICTORY_LAUNCHER_VERSION;
  if (!installer || !destination || !version) {
    throw new Error("Set VICTORY_LAUNCHER_VERSION and run node package-release.mjs <installer> <output-directory>.");
  }
  await packageRelease(installer, destination, version, process.env.VICTORY_UPDATER_PUBLIC_KEY?.trim());
}
