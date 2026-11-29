# Starts the title with the settings this fork is played with (README.md, "How to run it").
#   scripts\play.ps1 -Exe <path of your own copy's executable>
# -Safe         without the newer, faster ways (the first thing to try when something is wrong)
# -RayTracing   the title's own ray-traced indirect light: lit interiors, about a third slower
# -Fsr4K        PC FidelityFX at 3840x2160 (quality, balanced or performance): FSR 4.1.2 where AMD's SDK offers it for the card, FSR 3.1 otherwise
# -FsrDir       the folder of AMD's amd_fidelityfx_upscaler_dx12.dll (VICTORY_FIDELITYFX_DIR), which -Fsr4K needs.
# -DlssDir      with -Fsr4K: the folder of a Streamline release's DLLs (sl.interposer.dll, sl.common.dll,
#               sl.dlss.dll, nvngx_dlss.dll; VICTORY_DLSS_DIR): DLSS does the upscaling on an NVIDIA RTX card,
#               and the in-game menu (F4) switches between DLSS and FSR. -Upscaler fsr starts with FSR.
# -Build        target\diag (the default, the build all measurements are of) or target\release
#               Light DRED is requested by default for diag and requires --features diagnostics.
# -Memory       a measuring run of the ways to free memory that are built but off by default: title
#               memory the card reads in place instead of copied (VICTORY_INPLACE=1, with its probe and
#               census), host lists' allocators made afresh (VICTORY_ALLOCATOR_TRIM=64), memory given
#               back under pressure (VICTORY_RESIDENCY=1), a 512 MiB commit reserve given up when Windows
#               refuses memory, so that the allocation goes on instead of the run ending
#               (VICTORY_COMMIT_RESERVE_MB), and the address-space map once a minute (diag build).
#               With it the unified-memory plan's shadow mode (VICTORY_UMEM=shadow): a line every ten
#               seconds says what the plan would save; nothing is placed.
#               Compare its memory lines with a run without it, same place in the game.
# -Census       a mapping run of the title's own code, nothing changed: which of its functions make the
#               list calls (VICTORY_CALLERS=256, a line a minute) and what its allocator table holds
#               (VICTORY_ALLOCATORS=1, at 30 s and 150 s). For the allocator hook and the port.
# -AllocHook    the allocator hook (VICTORY_ALLOC_HOOK=1): every block the title's heaps hand out and
#               take back is counted, a line every 10 s. It places code of ours in the title's
#               allocator calls (observation only, byte-checked for build 1.0.2.1); new, not run yet.
# -Textures     the BCPack cache (VICTORY_BCPACK_CACHE=1): BCPack texture chunks, which the console's
#               hardware unpacks and we unpack on the CPU while streaming, are read already unpacked from
#               the cache folder; chunks unpacked in a run are added. With -Prepare, first unpacks all of
#               them (victory textures: about 10 GB on disk, a few minutes, once per copy). New, not run yet.
# -Affinity     where the title's threads run (VICTORY_AFFINITY): title (as it asks, console processor
#               numbers taken for the PC's: its five list-recording threads on processors 8-12), free (Windows
#               places them) or spread (each console processor an equal share of the PC's). New, not run yet.
# -Umem         the unified-memory plan (VICTORY_UMEM): shadow (counted and learned, nothing placed; what
#               -Memory turns on) or place (also applied: copies the plan learned in earlier runs put in
#               place or in the BAR are made there; the first run with it only learns). New, not run yet.
# -Wave64       VICTORY_WAVE_WIDE=safe: the 64-lane compute programs (GPU particles, decals, water) that no
#               other form gives on a GPU of 32-lane waves (NVIDIA) are translated with their branches taken
#               by the whole console wave, the two halves of a console wave meeting through a bounded wait
#               of their own (a meeting that does not come gives up: wrong results, no lost GPU). 24 of 26.
#               Programs that translated before keep their form. Prepare again with it. New, not run yet.
# -Port         the renderer patches built and measured but off by default (VICTORY_PORT_CONSTANTS,
#               _DESCRIPTORS, _CBV, _GUARD, _JOURNAL: 57-75 ms frames to about 45 when they were measured).
# -More         other settings: -More @{VICTORY_PANEL='1'}
# -LogTo        a folder: the run's output goes to output.txt there and its log to log.txt, written by
#               victory.exe itself (the launchers use it); with -Prepare what it says goes to output.txt.
# -Prepare      instead of playing, translate every shader of your copy into the cache (victory shaders),
#               then make the pipelines earlier runs drew with (victory warm --used), with the same
#               settings as a run with the same switches, so that the run finds all of them made.
#               Both can be stopped and go on later. Give the other switches you play with too.
# -Gpu          with -Prepare: the GPU to translate for (auto: this PC's; nvidia; amd). For another
#               PC's GPU only the translations are made: its driver makes its pipelines on that PC.
# Run it from a normal window, not as administrator: the driver then keeps its shader cache elsewhere.
param(
    [string]$Exe,
    [switch]$Prepare,
    [ValidateSet('auto', 'nvidia', 'amd')][string]$Gpu = 'auto',
    [switch]$Safe,
    [switch]$RayTracing,
    [switch]$Memory,
    [switch]$Census,
    [switch]$AllocHook,
    [switch]$Textures,
    [ValidateSet('title', 'free', 'spread')][string]$Affinity,
    [ValidateSet('shadow', 'place')][string]$Umem,
    [switch]$Port,
    [switch]$Wave64,
    [ValidateSet('quality', 'balanced', 'performance')][string]$Fsr4K,
    [string]$FsrDir,
    [string]$DlssDir,
    [ValidateSet('dlss', 'fsr')][string]$Upscaler,
    [ValidateSet('diag', 'release')][string]$Build = 'diag',
    [hashtable]$More = @{},
    [string]$LogTo
)
$settings = @{
    VICTORY_TEXTURE_NO_WAIT = '1'; VICTORY_RELAY = '2'; VICTORY_WIDE_BACK = '1'; VICTORY_CARD_REHASH_RUNS = '1'
    VICTORY_JOIN_COPIES = '1'; VICTORY_INDIRECT_WINDOW = '1'; VICTORY_RELAY_COPY = '1'; VICTORY_CARD_STEPS = '2'
    VICTORY_INDIRECT_BATCH = '2'; VICTORY_MAP_THREADS = '1'; VICTORY_TITLE_PRIORITIES = '0'; VICTORY_CARD_AWAKE = '1'
    VICTORY_SHOW_AFTER = '1'; VICTORY_AMBIENT = '0.8'
    # The pipelines the game makes are written down, so that Prepare can make them ahead
    # (victory warm --used) and a pipeline list can be passed to another PC.
    VICTORY_PIPELINE_BOOK = '1'
}
if ($Build -eq 'diag') { $settings.VICTORY_D3D12_DRED = 'light' }
if ($Safe) {
    $settings.VICTORY_UNDER_WIDE = '0'; $settings.VICTORY_LAND_ECHO = '0'
} else {
    $settings.VICTORY_THIN = '1'; $settings.VICTORY_JOIN_PARTS = '8'; $settings.VICTORY_UPLOAD_AHEAD = '1'
}
if ($RayTracing) { $settings.VICTORY_BVH_BUILDER = '1' }
if ($Memory) {
    # Level 1 only: windows, which shaders do not write. Level 2 (title buffers) must not meet
    # late waiting (inplace.rs), and the relay above turns that on.
    $settings.VICTORY_INPLACE = '1'; $settings.VICTORY_INPLACE_PROBE = '1'
    $settings.VICTORY_ALLOCATOR_TRIM = '64'; $settings.VICTORY_RESIDENCY = '1'
    $settings.VICTORY_COMMIT_RESERVE_MB = '512'; $settings.VICTORY_UMEM = 'shadow'
    if ($Build -eq 'diag') { $settings.VICTORY_MEMORY_MAP = '12' }
}
if ($Census) { $settings.VICTORY_CALLERS = '256'; $settings.VICTORY_ALLOCATORS = '1' }
if ($AllocHook) { $settings.VICTORY_ALLOC_HOOK = '1' }
if ($Textures) { $settings.VICTORY_BCPACK_CACHE = '1' }
if ($Affinity) { $settings.VICTORY_AFFINITY = $Affinity }
if ($Umem) { $settings.VICTORY_UMEM = $Umem }
if ($Wave64) { $settings.VICTORY_WAVE_WIDE = 'safe' }
if ($Port) {
    foreach ($k in 'CONSTANTS', 'DESCRIPTORS', 'CBV', 'GUARD', 'JOURNAL') { $settings["VICTORY_PORT_$k"] = '1' }
}
if ($Fsr4K) { $settings.VICTORY_FSR_4K = $Fsr4K.ToLowerInvariant() }
if ($FsrDir) { $settings.VICTORY_FIDELITYFX_DIR = $FsrDir }
if ($DlssDir) { $settings.VICTORY_DLSS_DIR = $DlssDir }
if ($Upscaler) { $settings.VICTORY_UPSCALER = $Upscaler }
foreach ($k in $More.Keys) { $settings[$k] = $More[$k] }

$victory = Join-Path $PSScriptRoot "..\target\$Build\victory.exe"
if (-not (Test-Path $victory)) { Write-Host "No $victory. Build it first (README.md)."; exit 1 }
if (-not $Prepare -and -not $Exe) { Write-Host "Give -Exe <path of your copy's executable>, or -Prepare."; exit 1 }
if ($Exe -and -not (Test-Path $Exe)) { Write-Host "No $Exe."; exit 1 }
# (Other settings left over in this window go; where your files are stays.)
$paths = 'VICTORY_CONFIG', 'VICTORY_GAME_DIR', 'VICTORY_CACHE_DIR', 'VICTORY_DATA_DIR', 'VICTORY_FIDELITYFX_DIR', 'VICTORY_DLSS_DIR'
$inherited = @(Get-ChildItem Env:VICTORY_* | Where-Object { $_.Name -notin $paths })
foreach ($entry in $inherited) { Remove-Item "Env:$($entry.Name)" }
foreach ($k in $settings.Keys) { Set-Item "Env:$k" $settings[$k] }
$discarded = $inherited | Where-Object {
    $_.Name -notin $More.Keys -and -not $_.Value.Equals([Environment]::GetEnvironmentVariable($_.Name))
} | Sort-Object Name
if ($discarded) {
    Write-Host "Discarded inherited values for $($discarded.Name -join ', '). Use -More to pass them explicitly."
}
# A command of victory.exe. With -LogTo, what it says (both streams) is added to output.txt there,
# through cmd.exe: Windows PowerShell 5.1 would wrap each line of a native program's errors.
function Invoke-Victory([string[]]$arguments) {
    if ($LogTo) {
        New-Item -ItemType Directory -Force $LogTo | Out-Null
        $out = Join-Path $LogTo 'output.txt'
        $line = (@((Resolve-Path $victory).Path) + $arguments | ForEach-Object { '"' + $_ + '"' }) -join ' '
        & cmd.exe /s /c " $line >> `"$out`" 2>&1 "
    } else {
        & $victory @arguments
    }
}
Push-Location (Join-Path $PSScriptRoot '..')   # victory.toml is looked for here
try {
    if ($Prepare) {
        # The shader archives of the configured game folder (victory.toml), or the folder of -Exe.
        $where = @()
        if ($Exe) { $where = @(Split-Path (Resolve-Path $Exe).Path) }
        if ($Textures) {
            Invoke-Victory (@('textures') + $where)
            if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
        }
        Invoke-Victory (@('shaders', '--gpu', $Gpu) + $where)
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
        if ($Gpu -eq 'auto') {
            Invoke-Victory @('warm', '--used')
            if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
        } else {
            Write-Host "Translations for $Gpu made; pipelines are made on a PC with that GPU (-Prepare there, or its first run)."
        }
    } else {
        $Exe = (Resolve-Path $Exe).Path
        if ($LogTo) {
            # Straight to the files: through PowerShell, Windows PowerShell 5.1 would wrap each
            # line of the log as an error record. Start-Process does not quote its arguments.
            New-Item -ItemType Directory -Force $LogTo | Out-Null
            $run = Start-Process -FilePath (Resolve-Path $victory).Path -ArgumentList "run `"$Exe`" --execute" `
                -WorkingDirectory (Get-Location).Path -NoNewWindow -Wait -PassThru `
                -RedirectStandardOutput (Join-Path $LogTo 'output.txt') -RedirectStandardError (Join-Path $LogTo 'log.txt')
            $global:LASTEXITCODE = $run.ExitCode
        } else {
            & $victory run $Exe --execute
        }
    }
} finally { Pop-Location }
