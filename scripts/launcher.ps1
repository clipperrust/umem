# The VIctory launcher: a menu over scripts\play.ps1 (start it with VIctory.cmd).
#   1 Play                    5 Choose the game folder
#   2 Play, safe mode         6 Build VIctory
#   3 Prepare the shaders     Q Quit
#   4 Test run: one run that measures memory and maps the game's code, its log
#     saved in a folder of its own to send to the developers.
#   7 The same with the allocator hook (code of ours in the game's allocator calls).
#   8 Memory plan test: two runs at the same place, the first learns where the game's memory is to
#     live, the second puts it there (-Umem place), both with the renderer patches (-Port).
# The game folder is asked for once and kept in %LOCALAPPDATA%\VIctory\game-dir.txt
# (VICTORY_GAME_DIR, if set, wins). Nothing of the game is copied anywhere.
param([string]$Choice)

$root = Split-Path $PSScriptRoot -Parent
$play = Join-Path $PSScriptRoot 'play.ps1'
$home_ = Join-Path $env:LOCALAPPDATA 'VIctory'
$saved = Join-Path $home_ 'game-dir.txt'
$exeName = 'game_scarlett_master.exe'

function Get-Build {
    # The build play.ps1 runs: diag (with the diagnostics feature) first, else release.
    foreach ($b in 'diag', 'release') {
        if (Test-Path (Join-Path $root "target\$b\victory.exe")) { return $b }
    }
    return $null
}

function Get-GameDir {
    if ($env:VICTORY_GAME_DIR -and (Test-Path (Join-Path $env:VICTORY_GAME_DIR $exeName))) { return $env:VICTORY_GAME_DIR }
    if (Test-Path $saved) {
        $dir = (Get-Content $saved -TotalCount 1).Trim()
        if ($dir -and (Test-Path (Join-Path $dir $exeName))) { return $dir }
    }
    return $null
}

function Set-GameDir {
    while ($true) {
        $dir = (Read-Host "Folder of your own copy of the game (the one with $exeName), or Enter to cancel").Trim().Trim('"')
        if (-not $dir) { return $null }
        if (Test-Path (Join-Path $dir $exeName)) {
            New-Item -ItemType Directory -Force $home_ | Out-Null
            Set-Content -Path $saved -Value $dir
            Write-Host "Game folder: $dir"
            return $dir
        }
        Write-Host "No $exeName in $dir."
    }
}

function Invoke-Build {
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        Write-Host 'cargo was not found. Install the Rust toolchain and the MSVC build tools (README.md, "How to run it").'
        return
    }
    Push-Location $root
    try {
        & cargo build --locked --profile diag -p victory --features diagnostics
        if ($LASTEXITCODE -ne 0) { Write-Host "The build failed (exit code $LASTEXITCODE)." }
    } finally { Pop-Location }
}

function Get-Ready {
    # The build and the game's executable, asking for what is missing; $null if still missing.
    $build = Get-Build
    if (-not $build) {
        Write-Host 'VIctory is not built yet.'
        if ((Read-Host 'Build it now? (y/n)') -match '^[yY]') { Invoke-Build | Out-Host; $build = Get-Build }
        if (-not $build) { return $null }
    }
    $dir = Get-GameDir
    if (-not $dir) { $dir = Set-GameDir }
    if (-not $dir) { return $null }
    return @{ Build = $build; Exe = (Join-Path $dir $exeName) }
}

function Write-PcInfo([string]$path) {
    # What the measurements need about this PC: no names of the PC or its user.
    $lines = @()
    try {
        $os = Get-CimInstance Win32_OperatingSystem -ErrorAction Stop
        $lines += "Windows: $($os.Caption) $($os.Version)"
        $cpu = Get-CimInstance Win32_Processor -ErrorAction Stop | Select-Object -First 1
        $lines += "CPU: $($cpu.Name.Trim()) ($($cpu.NumberOfCores) cores, $($cpu.NumberOfLogicalProcessors) threads)"
        $ram = (Get-CimInstance Win32_ComputerSystem -ErrorAction Stop).TotalPhysicalMemory
        $lines += ('RAM: {0:N1} GB' -f ($ram / 1GB))
        foreach ($gpu in Get-CimInstance Win32_VideoController -ErrorAction Stop) {
            $lines += "GPU: $($gpu.Name), driver $($gpu.DriverVersion)"
        }
    } catch { $lines += "(PC details not read: $($_.Exception.Message))" }
    if (Get-Command git -ErrorAction SilentlyContinue) {
        $commit = & git -C $root rev-parse --short HEAD 2>$null
        if ($commit) { $lines += "VIctory: $commit" }
    }
    Set-Content -Path $path -Value $lines
}

function Start-TestRun($ready, [switch]$Hook, [string]$Umem, [string]$Folder, [switch]$NoOpen) {
    $stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
    $dir = if ($Folder) { $Folder } else { Join-Path $home_ $(if ($Hook) { "runs\hook-$stamp" } else { "runs\test-$stamp" }) }
    New-Item -ItemType Directory -Force $dir | Out-Null
    Write-PcInfo (Join-Path $dir 'pc.txt')
    $log = Join-Path $dir 'log.txt'
    Write-Host ''
    Write-Host 'Test run: memory measures (-Memory) and the map of the game''s code (-Census).'
    Write-Host 'Play for about ten minutes, most of it in the open world, then quit the game.'
    Write-Host "Its log goes to $dir (nothing shows in this window meanwhile)."
    Write-Host ''
    # play.ps1 drops inherited VICTORY_* settings, so the log level goes in -More; -LogTo has
    # victory.exe write output.txt and log.txt itself.
    $options = @{ Exe = $ready.Exe; Build = $ready.Build; Memory = $true; Census = $true; More = @{ VICTORY_LOG = 'info' }; LogTo = $dir }
    if ($Hook) { $options.AllocHook = $true }
    if ($Umem) { $options.Umem = $Umem; $options.Port = $true }
    $started = Get-Date
    & $play @options
    $code = $LASTEXITCODE
    $minutes = ((Get-Date) - $started).TotalMinutes
    Add-Content -Path (Join-Path $dir 'pc.txt') -Value ('Run: {0:N1} minutes, exit code {1}' -f $minutes, $code)
    Write-Host ('The run ended after {0:N1} minutes (exit code {1}).' -f $minutes, $code)
    if (Test-Path $log) {
        $text = Get-Content $log
        $count = { param($pattern) @($text | Select-String -SimpleMatch $pattern).Count }
        Write-Host ("Lines in the log: unified memory shadow {0}, caller census {1}, allocator census {2}, allocator hook {3}, commit reserve given up {4}." -f `
            (& $count 'unified memory shadow'), (& $count 'caller census'), (& $count 'allocator census'), (& $count 'allocator hook'), (& $count 'commit reserve was given up'))
        foreach ($what in 'unified memory shadow', 'unified memory plan (', 'unified memory placed by the plan') {
            $last = $text | Select-String -SimpleMatch $what | Select-Object -Last 1
            if ($last) { Write-Host ''; Write-Host "Last '$what' line: $($last.Line)" }
        }
    }
    Write-Host ''
    if (-not $NoOpen) {
        Write-Host "Send the folder $dir (pc.txt, output.txt, log.txt)."
        Write-Host 'The log can hold paths of your PC (the game folder); look it over before you send it.'
        try { Start-Process explorer.exe $dir } catch { }
    }
}

# The memory plan test (choice 8): a run that learns, then one that applies what was learned.
function Start-PlanTest($ready) {
    $dir = Join-Path $home_ ("runs\umem-" + (Get-Date -Format 'yyyyMMdd-HHmmss'))
    Write-Host ''
    Write-Host 'Memory plan test, two runs. Play both at the SAME place (load the same save), about ten minutes each.'
    Write-Host 'Run 1 learns where the game''s memory is to live; run 2 puts it there.'
    Start-TestRun $ready -Umem 'shadow' -Folder (Join-Path $dir '1-learn') -NoOpen
    Read-Host 'Run 1 done. Press Enter to start run 2 (same save, same place)' | Out-Null
    Start-TestRun $ready -Umem 'place' -Folder (Join-Path $dir '2-place') -NoOpen
    Write-Host "Send the folder $dir (both runs: pc.txt, output.txt, log.txt)."
    Write-Host 'The logs can hold paths of your PC (the game folder); look them over before you send them.'
    try { Start-Process explorer.exe $dir } catch { }
}

function Show-Menu {
    $build = Get-Build
    $dir = Get-GameDir
    Write-Host ''
    Write-Host 'VIctory'
    Write-Host ('  build:       {0}' -f $(if ($build) { "target\$build" } else { 'not built yet (6)' }))
    Write-Host ('  game folder: {0}' -f $(if ($dir) { $dir } else { 'not chosen yet (5)' }))
    Write-Host ''
    Write-Host '  1  Play'
    Write-Host '  2  Play, safe mode (without the newest, faster ways: try it when something is wrong)'
    Write-Host '  3  Prepare: translate every shader ahead of time (before the first run; can be stopped)'
    Write-Host '  4  Test run: measure memory and map the game''s code, the log saved to send'
    Write-Host '  5  Choose the game folder'
    Write-Host '  6  Build VIctory (cargo, diag build)'
    Write-Host '  7  Test run with the allocator hook (new: code of ours in the game''s allocator calls; run 4 first)'
    Write-Host '  8  Memory plan test: two runs, the second puts the game''s memory where the first learned (new)'
    Write-Host '  Q  Quit'
}

# Dot-sourced (the window, launcher-gui.ps1, takes its functions): no menu.
if ($MyInvocation.InvocationName -eq '.') { return }

while ($true) {
    if ($Choice) { $c = $Choice; $Choice = $null; $once = $true } else { Show-Menu; $c = (Read-Host 'Choice').Trim(); $once = $false }
    switch -regex ($c) {
        '^[1-478]$' {
            $ready = Get-Ready
            if (-not $ready) { break }
            switch ($c) {
                '1' { & $play -Exe $ready.Exe -Build $ready.Build }
                '2' { & $play -Exe $ready.Exe -Build $ready.Build -Safe }
                '3' { & $play -Prepare -Exe $ready.Exe -Build $ready.Build }
                '4' { Start-TestRun $ready }
                '7' { Start-TestRun $ready -Hook }
                '8' { Start-PlanTest $ready }
            }
        }
        '^5$' { Set-GameDir | Out-Null }
        '^6$' { Invoke-Build }
        '^[qQ]$' { exit 0 }
        default { Write-Host "No choice '$c'." }
    }
    if ($once) { exit 0 }
}
