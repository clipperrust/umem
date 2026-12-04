import hashlib
import os
from pathlib import Path
import shutil
from urllib.request import urlopen
from zipfile import ZipFile

root = Path(os.environ["VICTORY_UPSCALER_SDK_DIR"])
root.mkdir(parents=True, exist_ok=True)

def download(name, url):
    path = root / name
    if not path.exists():
        temporary = path.with_suffix(".part")
        with urlopen(url, timeout=120) as response, temporary.open("wb") as output:
            shutil.copyfileobj(response, output)
        temporary.replace(path)
    return path

def verify(actual, expected, name):
    if actual != expected:
        raise SystemExit(f"Incorrect SHA-256 for {name}: {actual}")

amd = download("fidelityfx-2.4.0.zip",
    "https://codeload.github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/zip/refs/tags/v2.4.0")
# GitHub can regenerate source archives. Pin the bytes of the entries we ship.
amd_files = {
    "amd_fidelityfx_upscaler_dx12.dll": ("Kits/FidelityFX/signedbin/amd_fidelityfx_upscaler_dx12.dll", "aad4fccccb29084a655f9a4f9f613bd22c8c03fb4a0f8840148cc6543b4ccace"),
    "amd_fidelityfx_loader_dx12.dll": ("Kits/FidelityFX/signedbin/amd_fidelityfx_loader_dx12.dll", "e2191d3c0828be45eb8affd4e3ec0378f2293adc345b772a7170edcf3b021ecb"),
    "amd_fidelityfx_framegeneration_dx12.dll": ("Kits/FidelityFX/signedbin/amd_fidelityfx_framegeneration_dx12.dll", "e6843252f58b0341a0d80f6a20bc0d840643ee95bc48c22cac08745344577bb6"),
    "LICENSE.txt": ("Kits/FidelityFX/docs/license.md", "32357259b965d6a8001e9e508ba60eda6034027c5923a7d226ffbaff813c2bfb"),
    "THIRD-PARTY-NOTICES.txt": ("3rdpartynotice.md", "3b69b1a1011622557a81b55a9a211dd797d01b8160924a5ec51b4c3432d33a4f"),
}
(root / "amd").mkdir(exist_ok=True)
with ZipFile(amd) as archive:
    for name, (entry, digest) in amd_files.items():
        data = archive.read(f"FidelityFX-SDK-2.4.0/{entry}")
        verify(hashlib.sha256(data).hexdigest(), digest, name)
        (root / "amd" / name).write_bytes(data)

nvidia = download("streamline-2.14.16.zip",
    "https://github.com/NVIDIA-RTX/Streamline/releases/download/v2.14.16/streamline-sdk-v2.14.16.zip")
with nvidia.open("rb") as package:
    verify(hashlib.file_digest(package, "sha256").hexdigest(),
           "32041e51db0cab709a271b72a352281b690c2abbd669a827809401a5dd23956b", nvidia.name)
nvidia_files = {
    name: f"bin/x64/{name}" for name in (
        "sl.interposer.dll", "sl.common.dll", "sl.dlss.dll", "nvngx_dlss.dll",
        "sl.dlss_g.dll", "nvngx_dlssg.dll", "sl.reflex.dll", "sl.pcl.dll")
}
nvidia_files.update({
    "LICENSE.txt": "license.txt",
    "DLSS-LICENSE.txt": "bin/x64/nvngx_dlss.license.txt",
    "REFLEX-LICENSE.txt": "bin/x64/reflex.license.txt",
    "THIRD-PARTY-NOTICES.txt": "3rd-party-licenses.md",
})
(root / "nvidia").mkdir(exist_ok=True)
with ZipFile(nvidia) as archive:
    for name, entry in nvidia_files.items():
        (root / "nvidia" / name).write_bytes(archive.read(entry))
