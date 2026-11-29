# The VIctory launcher window (start it with VIctory-GUI.cmd; no console is shown). Everything is
# done from here: the game folder (your own copy, as dumped from your console), building VIctory,
# the options, playing, preparing the shaders, test runs and the memory plan test. What a build or
# a run says appears in the window as it goes, and is kept in a folder of its own under
# %LOCALAPPDATA%\VIctory\runs. The options are kept in %LOCALAPPDATA%\VIctory\launcher.json.
# scripts\launcher.ps1 (VIctory.cmd) is the same as a menu in a console.
#
# Written for Windows PowerShell 5.1 (the one every Windows 10 and 11 has).
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
[System.Windows.Forms.Application]::EnableVisualStyles()
# The console behind the window is hidden: an error that stops the script is shown instead.
trap {
    [void][System.Windows.Forms.MessageBox]::Show("The launcher stopped: $_`r`n`r`nscripts\launcher.ps1 (VIctory.cmd) is the same in a console.", 'VIctory')
    exit 1
}

# Get-Build, Get-GameDir, Write-PcInfo, $root, $play, $home_, $saved, $exeName (its menu does not run).
. (Join-Path $PSScriptRoot 'launcher.ps1')
$runs = Join-Path $home_ 'runs'
$settingsFile = Join-Path $home_ 'launcher.json'

function Q([string]$s) { "'" + ($s -replace "'", "''") + "'" }
function Say([string]$text) { [void][System.Windows.Forms.MessageBox]::Show($text, 'VIctory') }
function Ask([string]$text) { [System.Windows.Forms.MessageBox]::Show($text, 'VIctory', 'OKCancel') -eq 'OK' }

# --- What is chosen, and kept between sessions ------------------------------------------------

$choices = @{
    Profile  = @('diag', 'release')
    Affinity = @('As the game asks (title)', 'Windows places them (free)', 'Spread over every core (spread)')
    Umem     = @('Off', 'Learn (shadow)', 'Learn and apply (place)')
    Fsr      = @('Off', 'quality', 'balanced', 'performance')
    Gpu      = @('auto', 'nvidia', 'amd')
}

function Read-Settings {
    $s = @{}
    if (Test-Path $settingsFile) {
        try {
            $j = Get-Content $settingsFile -Raw | ConvertFrom-Json
            foreach ($p in $j.PSObject.Properties) { $s[$p.Name] = $p.Value }
        } catch { }
    }
    return $s
}

function Save-Settings {
    $s = [ordered]@{}
    foreach ($name in $checks.Keys) { $s[$name] = $checks[$name].Checked }
    foreach ($name in $combos.Keys) { $s[$name] = $combos[$name].SelectedIndex }
    $s.More = $more.Text
    foreach ($name in $folders.Keys) { $s[$name] = $folders[$name].Text }
    $s.Profile = $profileBox.SelectedIndex
    New-Item -ItemType Directory -Force $home_ | Out-Null
    $s | ConvertTo-Json | Set-Content -Path $settingsFile -Encoding UTF8
}

# --- The window -----------------------------------------------------------------------------

$form = New-Object System.Windows.Forms.Form
$form.Text = 'VIctory'
$form.ClientSize = New-Object System.Drawing.Size(980, 812)
$form.MinimumSize = New-Object System.Drawing.Size(900, 712)
$form.StartPosition = 'CenterScreen'
$font = New-Object System.Drawing.Font('Segoe UI', 9)
$form.Font = $font

function Add-To($parent, $control, [int]$x, [int]$y, [int]$w, [int]$h) {
    $control.Location = New-Object System.Drawing.Point($x, $y)
    $control.Size = New-Object System.Drawing.Size($w, $h)
    $parent.Controls.Add($control)
    return $control
}
function New-Label($parent, [string]$text, [int]$x, [int]$y, [int]$w) {
    $l = Add-To $parent (New-Object System.Windows.Forms.Label) $x $y $w 20
    $l.Text = $text
    return $l
}
function New-Group([string]$text, [int]$x, [int]$y, [int]$w, [int]$h) {
    $g = Add-To $form (New-Object System.Windows.Forms.GroupBox) $x $y $w $h
    $g.Text = $text
    return $g
}
$tips = New-Object System.Windows.Forms.ToolTip
$tips.AutoPopDelay = 20000

# The game.
$gameBox = New-Group 'Game (your own copy, as dumped from your console)' 12 8 470 108
$folder = Add-To $gameBox (New-Object System.Windows.Forms.TextBox) 12 24 340 23
$folder.ReadOnly = $true
$browse = Add-To $gameBox (New-Object System.Windows.Forms.Button) 360 22 98 27
$browse.Text = 'Choose...'
$gameState = Add-To $gameBox (New-Object System.Windows.Forms.Label) 12 54 446 48

# The engine.
$engineBox = New-Group 'VIctory (the engine)' 494 8 474 108
New-Label $engineBox 'Build' 12 27 40 | Out-Null
$profileBox = Add-To $engineBox (New-Object System.Windows.Forms.ComboBox) 56 24 92 23
$profileBox.DropDownStyle = 'DropDownList'
[void]$profileBox.Items.AddRange($choices.Profile)
$tips.SetToolTip($profileBox, 'diag: the build all measurements are of (with diagnostics); release: a little faster, less to tell.')
$buildButton = Add-To $engineBox (New-Object System.Windows.Forms.Button) 156 22 110 27
$buildButton.Text = 'Build VIctory'
$rustLink = Add-To $engineBox (New-Object System.Windows.Forms.LinkLabel) 276 27 190 20
$rustLink.Text = 'Get Rust (rustup.rs)'
$engineState = Add-To $engineBox (New-Object System.Windows.Forms.Label) 12 56 454 46

# The options.
$optBox = New-Group 'Options' 12 122 956 184
$checks = [ordered]@{}
function New-Check([string]$name, [string]$text, [int]$x, [int]$y, [string]$tip) {
    $c = Add-To $optBox (New-Object System.Windows.Forms.CheckBox) $x $y 300 22
    $c.Text = $text
    $tips.SetToolTip($c, $tip)
    $checks[$name] = $c
}
New-Check 'Safe' 'Safe mode' 12 22 'Without the newest, faster ways: the first thing to try when something is wrong.'
New-Check 'RayTracing' 'Ray tracing (the game''s own lighting)' 12 46 'Lit interiors; about a third slower.'
New-Check 'Port' 'Renderer patches (faster)' 12 70 'VICTORY_PORT_CONSTANTS, _DESCRIPTORS, _CBV, _GUARD, _JOURNAL: built and measured (57-75 ms frames to about 45), off by default.'
New-Check 'Textures' 'Texture cache (fewer stutters)' 12 94 'BCPack textures read already unpacked (VICTORY_BCPACK_CACHE). Prepare fills it once (about 10 GB).'
New-Check 'Memory' 'Memory measures (-Memory)' 12 118 'The ways to free memory that are built but off, and the measures of them in the log.'
New-Check 'Wave64' 'Particle shaders on NVIDIA (new)' 12 142 'VICTORY_WAVE_WIDE=safe: 24 more of the game''s 64-lane compute shaders translate for NVIDIA cards, their two halves meeting through a bounded wait (a stuck meeting gives up instead of stopping the GPU). Prepare again after changing it.'
New-Check 'Census' 'Map the game''s code (-Census)' 320 22 'Which of the game''s functions make the graphics calls, and its allocators: for the port. Changes nothing.'
New-Check 'AllocHook' 'Allocator hook (new)' 320 46 'Code of ours in the game''s allocator calls counts every block (observation only).'
New-Check 'Debug' 'Detailed log' 320 70 'VICTORY_LOG=debug instead of info: a much larger log.'
$combos = [ordered]@{}
function New-Combo([string]$name, [string]$text, [int]$x, [int]$y, [string[]]$items, [string]$tip) {
    New-Label $optBox $text $x ($y + 3) 130 | Out-Null
    $c = Add-To $optBox (New-Object System.Windows.Forms.ComboBox) ($x + 132) $y 180 23
    $c.DropDownStyle = 'DropDownList'
    [void]$c.Items.AddRange($items)
    $c.SelectedIndex = 0
    $tips.SetToolTip($c, $tip)
    $combos[$name] = $c
}
New-Combo 'Affinity' 'Game threads' 630 20 $choices.Affinity 'Where the game''s threads run (VICTORY_AFFINITY). The game pins them to the console''s core numbers; free lets Windows place them.'
New-Combo 'Umem' 'Unified memory' 630 50 $choices.Umem 'VICTORY_UMEM: Learn counts where each copy of the game''s memory should live; Learn and apply also puts them there (from the run after one that learned).'
New-Combo 'Fsr' 'FSR at 4K' 630 80 $choices.Fsr 'PC FidelityFX upscaling to 3840x2160 (needs VICTORY_FIDELITYFX_DIR).'
New-Combo 'Gpu' 'Shaders for' 630 110 $choices.Gpu 'Prepare: the GPU the shaders are translated for (auto: this PC''s).'
New-Label $optBox 'More settings (NAME=value, one a line)' 320 96 300 | Out-Null
$more = Add-To $optBox (New-Object System.Windows.Forms.TextBox) 320 118 300 56
$more.Multiline = $true
$more.ScrollBars = 'Vertical'
$tips.SetToolTip($more, 'Other VICTORY_ settings, for example VICTORY_FRAME_INTERVAL_MS=16.667')
$optHelp = New-Label $optBox 'Point at an option for what it does. They are kept for next time.' 630 146 316
$optHelp.ForeColor = [System.Drawing.Color]::DimGray

# Upscaling: FSR at 4K (above) and, on an NVIDIA RTX card, DLSS.
$upBox = New-Group 'Upscaling (with FSR at 4K; F4 in the game switches between DLSS and FSR)' 12 312 956 66
$folders = [ordered]@{}
function New-Folder([string]$name, [string]$text, [int]$x, [string]$tip) {
    New-Label $upBox $text $x 30 104 | Out-Null
    $t = Add-To $upBox (New-Object System.Windows.Forms.TextBox) ($x + 106) 27 196 23
    $tips.SetToolTip($t, $tip)
    $b = Add-To $upBox (New-Object System.Windows.Forms.Button) ($x + 306) 25 34 27
    $b.Text = '...'
    $b.Tag = $t
    $b.Add_Click({
        $dialog = New-Object System.Windows.Forms.FolderBrowserDialog
        $dialog.Description = $tips.GetToolTip($this.Tag)
        if ($dialog.ShowDialog($form) -eq 'OK') { $this.Tag.Text = $dialog.SelectedPath }
    })
    $folders[$name] = $t
}
New-Folder 'FsrDir' 'AMD FSR folder' 12 'The folder of amd_fidelityfx_upscaler_dx12.dll (AMD''s FidelityFX SDK), which FSR at 4K needs.'
New-Folder 'DlssDir' 'DLSS folder' 362 'The folder of a Streamline release''s DLLs: sl.interposer.dll, sl.common.dll, sl.dlss.dll and nvngx_dlss.dll (NVIDIA RTX cards).'
New-Label $upBox 'Start with' 724 30 74 | Out-Null
$startWith = Add-To $upBox (New-Object System.Windows.Forms.ComboBox) 800 27 144 23
$startWith.DropDownStyle = 'DropDownList'
[void]$startWith.Items.AddRange([string[]]@('DLSS if there', 'FSR'))
$startWith.SelectedIndex = 0
$tips.SetToolTip($startWith, 'Which upscaler the game starts with when both are there; F4 in the game switches.')
$combos['Upscaler'] = $startWith

# The actions.
$actBox = New-Group 'Run' 12 384 956 64
$buttons = [ordered]@{}
function New-Action([string]$name, [string]$text, [int]$x, [int]$w, [string]$tip) {
    $b = Add-To $actBox (New-Object System.Windows.Forms.Button) $x 22 $w 32
    $b.Text = $text
    $tips.SetToolTip($b, $tip)
    $buttons[$name] = $b
}
New-Action 'Play' 'Play' 12 110 'The game with the options above.'
New-Action 'Prepare' 'Prepare shaders' 128 130 'Every shader translated ahead of time, then the pipelines earlier runs used (and the texture cache, with that option). Before the first run; can be stopped and goes on later.'
New-Action 'Test' 'Test run' 264 110 'One run with the memory measures and the map of the game''s code. Play about ten minutes, most of it in the open world, then quit: its folder is opened to send.'
New-Action 'Plan' 'Memory plan test (2 runs)' 380 180 'Two runs at the same place (load the same save): the first learns where the game''s memory is to live, the second puts it there. With the renderer patches.'
New-Action 'Stop' 'Stop' 566 90 'Ends what is running (the game, a build, or a preparation).'
New-Action 'Runs' 'Open runs folder' 662 130 'The folders of earlier runs, with their logs.'
New-Action 'Shortcut' 'Desktop shortcut' 798 146 'A shortcut on the desktop that opens this window.'
# A second row: the pipeline list.
$actBox.Height = 104
function New-Action2([string]$name, [string]$text, [int]$x, [int]$w, [string]$tip) {
    $b = Add-To $actBox (New-Object System.Windows.Forms.Button) $x 62 $w 32
    $b.Text = $text
    $tips.SetToolTip($b, $tip)
    $buttons[$name] = $b
}
New-Action2 'Export' 'Export pipeline list...' 12 180 'Saves the pipelines your runs drew with to a file (no game code in it), for another PC: its first run then stutters far less.'
New-Action2 'Import' 'Import pipeline list...' 198 180 'Adds a pipeline list from another PC: the shaders are taken from your copy of the game. Then press Prepare shaders.'

# What is running, and what it says.
$status = Add-To $form (New-Object System.Windows.Forms.Label) 12 496 956 20
$status.Text = 'Ready.'
$log = Add-To $form (New-Object System.Windows.Forms.TextBox) 12 518 956 282
$log.Multiline = $true
$log.ReadOnly = $true
$log.ScrollBars = 'Both'
$log.WordWrap = $false
$log.Font = New-Object System.Drawing.Font('Consolas', 9)
$log.BackColor = [System.Drawing.Color]::White
$log.Anchor = 'Top, Bottom, Left, Right'
foreach ($c in @($optBox, $upBox, $actBox, $status)) { $c.Anchor = 'Top, Left, Right' }
$engineBox.Anchor = 'Top, Left, Right'

# Settings back as they were.
$kept = Read-Settings
foreach ($name in $checks.Keys) { if ($kept.ContainsKey($name)) { $checks[$name].Checked = [bool]$kept[$name] } }
foreach ($name in $combos.Keys) {
    if ($kept.ContainsKey($name)) {
        $i = [int]$kept[$name]
        if ($i -ge 0 -and $i -lt $combos[$name].Items.Count) { $combos[$name].SelectedIndex = $i }
    }
}
if ($kept.ContainsKey('More')) { $more.Text = [string]$kept.More }
foreach ($name in $folders.Keys) { if ($kept.ContainsKey($name)) { $folders[$name].Text = [string]$kept[$name] } }
$profileBox.SelectedIndex = 0
if ($kept.ContainsKey('Profile')) { $profileBox.SelectedIndex = [Math]::Max(0, [Math]::Min(1, [int]$kept.Profile)) }

# --- The log pane -----------------------------------------------------------------------------

function Write-Log([string]$text) {
    if (-not $text) { return }
    # Colour codes out (a 5.1 string has no escape for the escape character).
    $text = $text -replace ([string][char]27 + '\[[0-9;]*[A-Za-z]'), '' -replace "`r?`n", "`r`n"
    if ($log.TextLength -gt 600000) { $log.Text = $log.Text.Substring($log.TextLength - 300000) }
    $log.AppendText($text)
}
function Write-Note([string]$text) { Write-Log ("`r`n=== $text`r`n") }

# New bytes of a file being written by another process.
$positions = @{}
function Read-New([string]$path) {
    if (-not (Test-Path -LiteralPath $path)) { return '' }
    $fs = $null
    try {
        $fs = [System.IO.File]::Open($path, 'Open', 'Read', 'ReadWrite')
        $pos = 0L
        if ($positions.ContainsKey($path)) { $pos = [long]$positions[$path] }
        if ($fs.Length -lt $pos) { $pos = 0L }
        $n = [int][Math]::Min($fs.Length - $pos, 1MB)
        if ($n -le 0) { return '' }
        $fs.Position = $pos
        $buf = New-Object byte[] $n
        $read = $fs.Read($buf, 0, $n)
        $positions[$path] = $pos + $read
        return [System.Text.Encoding]::UTF8.GetString($buf, 0, $read)
    } catch { return '' } finally { if ($fs) { $fs.Dispose() } }
}

# --- Jobs: one hidden process at a time, its files shown as they grow -------------------------

$script:job = $null

function Start-Hidden([string]$file, [string]$arguments) {
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $file
    $psi.Arguments = $arguments
    $psi.WorkingDirectory = $root
    $psi.UseShellExecute = $false
    # A console of its own, never shown: the game's console output goes to the files.
    $psi.CreateNoWindow = $true
    return [System.Diagnostics.Process]::Start($psi)
}

# Runs PowerShell code (encoded: no quoting of paths to get wrong) in a hidden process.
function Start-Code([string]$code) {
    $encoded = [Convert]::ToBase64String([System.Text.Encoding]::Unicode.GetBytes($code))
    return Start-Hidden 'powershell.exe' "-NoProfile -ExecutionPolicy Bypass -EncodedCommand $encoded"
}

# `name`: what the status line says; `files`: what is shown as it grows; `done`: run afterwards
# with the exit code.
function Start-Job2([string]$name, $process, [string[]]$files, [scriptblock]$done) {
    $script:job = @{ Name = $name; Process = $process; Files = $files; Done = $done; Started = Get-Date; Stopped = $false }
    foreach ($f in $files) { $positions.Remove($f) }
    Update-State
}

function Stop-Job2 {
    if (-not $script:job) { return }
    $p = $script:job.Process
    # What would follow it (a second run, a folder opened) does not.
    $script:job.Stopped = $true
    if ($p -and -not $p.HasExited) {
        # The whole tree: powershell, play.ps1's victory.exe, cargo's compilers.
        Start-Process -FilePath 'taskkill.exe' -ArgumentList "/T /F /PID $($p.Id)" -WindowStyle Hidden -Wait
    }
}

function Test-Busy {
    if ($script:job) { Say "Something is running: $($script:job.Name). Stop it first, or wait for it."; return $true }
    return $false
}

$timer = New-Object System.Windows.Forms.Timer
$timer.Interval = 400
$timer.Add_Tick({
    $j = $script:job
    if (-not $j) { return }
    foreach ($f in $j.Files) { Write-Log (Read-New $f) }
    $elapsed = (Get-Date) - $j.Started
    $status.Text = ('{0}: {1:hh\:mm\:ss}' -f $j.Name, $elapsed)
    if ($j.Process.HasExited) {
        foreach ($f in $j.Files) { Write-Log (Read-New $f) }
        $code = $j.Process.ExitCode
        $script:job = $null
        Write-Note ('{0} ended after {1:hh\:mm\:ss} (exit code {2}).' -f $j.Name, $elapsed, $code)
        $status.Text = ('{0} ended (exit code {1}).' -f $j.Name, $code)
        Update-State
        if ($j.Stopped) { Write-Note "$($j.Name) was stopped." }
        elseif ($j.Done) { & $j.Done $code $elapsed }
    }
})

# --- State ---------------------------------------------------------------------------------

function Get-GameReport([string]$dir) {
    if (-not $dir) { return 'Choose the folder of your copy of the game (the one with game_scarlett_master.exe).' }
    $parts = @()
    $parts += $(if (Test-Path (Join-Path $dir 'shaders.rpf')) { 'shaders.rpf found' } else { 'no shaders.rpf (shaders cannot be prepared)' })
    $rpf = @(Get-ChildItem -LiteralPath $dir -Filter '*.rpf' -Recurse -ErrorAction SilentlyContinue).Count
    $ttpf = @(Get-ChildItem -LiteralPath (Join-Path $dir 'data') -Filter '*.ttpf' -Recurse -ErrorAction SilentlyContinue).Count
    $parts += "$rpf archives, $ttpf texture files"
    $partial = @(Get-ChildItem -LiteralPath $dir -Filter '*.part' -Recurse -ErrorAction SilentlyContinue)
    $text = 'Game found: ' + ($parts -join '; ') + '.'
    if ($partial.Count -gt 0) {
        $text += " WARNING: $($partial.Count) files end in .part (a copy not finished, for example $($partial[0].Name)): dump them again before playing."
    }
    return $text
}

function Update-State {
    $dir = Get-GameDir
    $folder.Text = $(if ($dir) { $dir } else { '(not chosen yet)' })
    if ($script:gameDirShown -ne $dir) {
        $script:gameDirShown = $dir
        $gameState.Text = Get-GameReport $dir
    }
    $hasCargo = [bool](Get-Command cargo -ErrorAction SilentlyContinue)
    $rustLink.Visible = -not $hasCargo
    $built = Get-Build
    $engineState.Text = $(if ($built) {
            $exe = Join-Path $root "target\$built\victory.exe"
            'Built: target\{0}\victory.exe, {1:yyyy-MM-dd HH:mm}.' -f $built, (Get-Item $exe).LastWriteTime
        } elseif ($hasCargo) { 'Not built yet: press Build VIctory (a first build takes 10-20 minutes).' }
        else { 'Not built yet, and the Rust toolchain was not found: install it (and the Visual Studio C++ build tools), then press Build.' })
    $busy = [bool]$script:job
    foreach ($name in $buttons.Keys) {
        if ($name -eq 'Stop') { $buttons[$name].Enabled = $busy }
        elseif ($name -in 'Runs', 'Shortcut') { $buttons[$name].Enabled = $true }
        else { $buttons[$name].Enabled = -not $busy }
    }
    $buildButton.Enabled = -not $busy
    $browse.Enabled = -not $busy
}

# The build (the one chosen, if it is there) and the game's executable, or $null after saying
# what is missing.
function Get-Ready {
    $build = [string]$profileBox.SelectedItem
    if (-not (Test-Path (Join-Path $root "target\$build\victory.exe"))) { $build = Get-Build }
    if (-not $build) { Say 'VIctory is not built yet: press Build VIctory first.'; return $null }
    $dir = Get-GameDir
    if (-not $dir) { Say "Choose the folder of your copy of the game first (the one with $exeName)."; return $null }
    return @{ Build = $build; Exe = (Join-Path $dir $exeName); Dir = $dir }
}

# --- What play.ps1 is given -------------------------------------------------------------------

# The options as play.ps1 arguments (PowerShell code). `add`: switches the action adds.
function Get-PlayArgs([hashtable]$add) {
    $a = ''
    $on = @{}
    foreach ($name in 'Safe', 'RayTracing', 'Port', 'Textures', 'Memory', 'Census', 'AllocHook', 'Wave64') { $on[$name] = $checks[$name].Checked }
    foreach ($k in $add.Keys) { if ($add[$k] -is [bool]) { $on[$k] = $add[$k] } }
    foreach ($name in $on.Keys) { if ($on[$name]) { $a += " -$name" } }
    $affinity = @('', 'free', 'spread')[$combos.Affinity.SelectedIndex]
    if ($affinity) { $a += " -Affinity $affinity" }
    $umem = @('', 'shadow', 'place')[$combos.Umem.SelectedIndex]
    if ($add.ContainsKey('Umem')) { $umem = $add.Umem }
    if ($umem) { $a += " -Umem $umem" }
    $fsr = @('', 'quality', 'balanced', 'performance')[$combos.Fsr.SelectedIndex]
    if ($fsr) { $a += " -Fsr4K $fsr" }
    if ($folders.FsrDir.Text.Trim()) { $a += " -FsrDir $(Q $folders.FsrDir.Text.Trim())" }
    if ($folders.DlssDir.Text.Trim()) { $a += " -DlssDir $(Q $folders.DlssDir.Text.Trim())" }
    if ($combos.Upscaler.SelectedIndex -eq 1) { $a += ' -Upscaler fsr' }
    # More settings, and the log level.
    $pairs = @("'VICTORY_LOG' = '$(if ($checks.Debug.Checked) { 'debug' } else { 'info' })'")
    foreach ($line in ($more.Text -split "`r?`n")) {
        $line = $line.Trim()
        if (-not $line -or $line.StartsWith('#')) { continue }
        $i = $line.IndexOf('=')
        if ($i -lt 1) { continue }
        $pairs += "$(Q $line.Substring(0, $i).Trim()) = $(Q $line.Substring($i + 1).Trim())"
    }
    $a += ' -More @{ ' + ($pairs -join '; ') + ' }'
    return $a
}

function Test-More {
    foreach ($line in ($more.Text -split "`r?`n")) {
        $line = $line.Trim()
        if (-not $line -or $line.StartsWith('#')) { continue }
        $i = $line.IndexOf('=')
        if ($i -lt 1 -or -not $line.Substring(0, $i).Trim().StartsWith('VICTORY_')) {
            Say "More settings: '$line' is not NAME=value with a name starting VICTORY_."
            return $false
        }
    }
    return $true
}

function New-RunDir([string]$kind) {
    $dir = Join-Path $runs ('{0}-{1}' -f $kind, (Get-Date -Format 'yyyyMMdd-HHmmss'))
    New-Item -ItemType Directory -Force $dir | Out-Null
    return $dir
}

# Starts play.ps1 for `ready` with `args` (PowerShell code), writing into `dir`.
function Start-Play([string]$name, $ready, [string]$playArgs, [string]$dir, [scriptblock]$done) {
    $code = "& $(Q $play) -Exe $(Q $ready.Exe) -Build $($ready.Build)$playArgs -LogTo $(Q $dir); exit `$LASTEXITCODE"
    Write-Note "$name, into $dir"
    Set-Content -Path (Join-Path $dir 'command.txt') -Value "play.ps1 -Exe <game> -Build $($ready.Build)$playArgs"
    $p = Start-Code $code
    Start-Job2 $name $p @((Join-Path $dir 'output.txt'), (Join-Path $dir 'log.txt')) $done
}

# Only the last ten folders of plain play sessions are kept (test runs are all kept).
function Remove-OldPlays {
    Get-ChildItem -LiteralPath $runs -Directory -Filter 'play-*' -ErrorAction SilentlyContinue |
        Sort-Object Name -Descending | Select-Object -Skip 10 |
        ForEach-Object { Remove-Item -LiteralPath $_.FullName -Recurse -Force -ErrorAction SilentlyContinue }
}

# After a test run: its length in pc.txt, and the lines worth a look.
function Complete-TestRun([string]$dir, $code, $elapsed) {
    Add-Content -Path (Join-Path $dir 'pc.txt') -Value ('Run: {0:N1} minutes, exit code {1}' -f $elapsed.TotalMinutes, $code)
    $logFile = Join-Path $dir 'log.txt'
    if (Test-Path $logFile) {
        foreach ($what in 'unified memory shadow', 'unified memory plan (', 'unified memory placed by the plan', 'allocator hook', 'caller census') {
            $last = Select-String -LiteralPath $logFile -SimpleMatch $what | Select-Object -Last 1
            if ($last) { Write-Note "last '$what' line: $($last.Line)" }
        }
    }
}

# --- Buttons --------------------------------------------------------------------------------

$browse.Add_Click({
    $dialog = New-Object System.Windows.Forms.FolderBrowserDialog
    $dialog.Description = "The folder of your copy of the game (the one with $exeName)"
    if ($dialog.ShowDialog($form) -ne 'OK') { return }
    if (-not (Test-Path (Join-Path $dialog.SelectedPath $exeName))) { Say "No $exeName in $($dialog.SelectedPath)."; return }
    New-Item -ItemType Directory -Force $home_ | Out-Null
    Set-Content -Path $saved -Value $dialog.SelectedPath
    Update-State
})

$rustLink.Add_LinkClicked({ Start-Process 'https://rustup.rs' })

$buildButton.Add_Click({
    if (Test-Busy) { return }
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        Say 'The Rust toolchain was not found. Install it from rustup.rs (with the Visual Studio C++ build tools it asks for), then open this window again.'
        return
    }
    Save-Settings
    $dir = New-RunDir 'build'
    $out = Join-Path $dir 'output.txt'
    $cargo = $(if ($profileBox.SelectedItem -eq 'release') { 'cargo build --locked --release -p victory' }
        else { 'cargo build --locked --profile diag -p victory --features diagnostics' })
    Write-Note "$cargo (in $root)"
    # Through cmd.exe, so that both of cargo's streams go to the file as they are.
    $p = Start-Hidden 'cmd.exe' "/s /c `" $cargo > `"$out`" 2>&1 `""
    Start-Job2 'Building VIctory' $p @($out) {
        param($code)
        if ($code -eq 0) { Write-Note 'VIctory is built.' } else { Say "The build failed (exit code $code): the window's log says why." }
    }
})

$buttons.Play.Add_Click({
    if ((Test-Busy) -or -not (Test-More)) { return }
    $ready = Get-Ready
    if (-not $ready) { return }
    Save-Settings
    Remove-OldPlays
    Start-Play 'Playing' $ready (Get-PlayArgs @{}) (New-RunDir 'play') $null
})

$buttons.Prepare.Add_Click({
    if ((Test-Busy) -or -not (Test-More)) { return }
    $ready = Get-Ready
    if (-not $ready) { return }
    if (-not (Test-Path (Join-Path $ready.Dir 'shaders.rpf'))) { Say "No shaders.rpf in $($ready.Dir): the shaders cannot be prepared."; return }
    Save-Settings
    $playArgs = (Get-PlayArgs @{}) + " -Prepare -Gpu $($combos.Gpu.SelectedItem)"
    $dir = New-RunDir 'prepare'
    $code = "& $(Q $play) -Exe $(Q $ready.Exe) -Build $($ready.Build)$playArgs -LogTo $(Q $dir); exit `$LASTEXITCODE"
    Write-Note "Preparing, into $dir"
    Start-Job2 'Preparing' (Start-Code $code) @((Join-Path $dir 'output.txt')) {
        param($code)
        if ($code -eq 0) { Write-Note 'Prepared.' }
    }
})

$buttons.Test.Add_Click({
    if ((Test-Busy) -or -not (Test-More)) { return }
    $ready = Get-Ready
    if (-not $ready) { return }
    Save-Settings
    $dir = New-RunDir $(if ($checks.AllocHook.Checked) { 'hook' } else { 'test' })
    Write-PcInfo (Join-Path $dir 'pc.txt')
    Say 'Test run: play about ten minutes, most of it in the open world, then quit the game. Its folder opens afterwards: send it (look the log over first: it can hold paths of your PC).'
    $script:testDir = $dir
    Start-Play 'Test run' $ready (Get-PlayArgs @{ Memory = $true; Census = $true }) $dir {
        param($code, $elapsed)
        Complete-TestRun $script:testDir $code $elapsed
        Start-Process explorer.exe $script:testDir
    }
})

$buttons.Plan.Add_Click({
    if ((Test-Busy) -or -not (Test-More)) { return }
    $ready = Get-Ready
    if (-not $ready) { return }
    Save-Settings
    $base = New-RunDir 'umem'
    $first = Join-Path $base '1-learn'
    $second = Join-Path $base '2-place'
    New-Item -ItemType Directory -Force $first, $second | Out-Null
    Write-PcInfo (Join-Path $first 'pc.txt')
    Write-PcInfo (Join-Path $second 'pc.txt')
    if (-not (Ask 'Memory plan test, two runs of about ten minutes. Play both from the SAME save at the SAME place. Run 1 learns where the game''s memory is to live; run 2 puts it there. Start run 1?')) { return }
    $playArgs2 = Get-PlayArgs @{ Memory = $true; Census = $true; Port = $true; Umem = 'place' }
    $script:plan = @{ Ready = $ready; Base = $base; First = $first; Second = $second; Args = $playArgs2 }
    Start-Play 'Memory plan test, run 1 (learning)' $ready (Get-PlayArgs @{ Memory = $true; Census = $true; Port = $true; Umem = 'shadow' }) $first {
        param($code, $elapsed)
        Complete-TestRun $script:plan.First $code $elapsed
        $p = $script:plan
        if (-not (Ask 'Run 1 is done. Start run 2 now, from the same save at the same place?')) { Start-Process explorer.exe $p.Base; return }
        Start-Play 'Memory plan test, run 2 (applying)' $p.Ready $p.Args $p.Second {
            param($code, $elapsed)
            Complete-TestRun $script:plan.Second $code $elapsed
            Say "Both runs are done. Send the folder $($script:plan.Base) (look the logs over first: they can hold paths of your PC)."
            Start-Process explorer.exe $script:plan.Base
        }
    }
})

# victory.exe with `arguments` (already quoted), hidden, what it says shown here.
function Start-Victory([string]$name, [string]$arguments, [scriptblock]$done) {
    $ready = Get-Ready
    if (-not $ready) { return }
    $dir = New-RunDir 'pipelines'
    $out = Join-Path $dir 'output.txt'
    $exe = Join-Path $root "target\$($ready.Build)\victory.exe"
    Write-Note "$name"
    $p = Start-Hidden 'cmd.exe' "/s /c `" `"$exe`" $arguments > `"$out`" 2>&1 `""
    Start-Job2 $name $p @($out) $done
}

$buttons.Export.Add_Click({
    if (Test-Busy) { return }
    $dialog = New-Object System.Windows.Forms.SaveFileDialog
    $dialog.Filter = 'Pipeline list (*.txt)|*.txt'
    $dialog.FileName = 'victory-pipelines.txt'
    if ($dialog.ShowDialog($form) -ne 'OK') { return }
    Start-Victory 'Exporting the pipeline list' "pipelines export `"$($dialog.FileName)`"" $null
})

$buttons.Import.Add_Click({
    if (Test-Busy) { return }
    $ready = Get-Ready
    if (-not $ready) { return }
    $dialog = New-Object System.Windows.Forms.OpenFileDialog
    $dialog.Filter = 'Pipeline list (*.txt)|*.txt|All files|*.*'
    if ($dialog.ShowDialog($form) -ne 'OK') { return }
    Start-Victory 'Importing the pipeline list' "pipelines import `"$($dialog.FileName)`" `"$($ready.Dir)`"" {
        param($code)
        if ($code -eq 0) { Say 'Imported. Press Prepare shaders now: it makes the imported pipelines for this PC.' }
    }
})

$buttons.Stop.Add_Click({
    if ($script:job -and (Ask "Stop $($script:job.Name)?")) { Stop-Job2 }
})

$buttons.Runs.Add_Click({
    New-Item -ItemType Directory -Force $runs | Out-Null
    Start-Process explorer.exe $runs
})

$buttons.Shortcut.Add_Click({
    $desktop = [Environment]::GetFolderPath('Desktop')
    $link = (New-Object -ComObject WScript.Shell).CreateShortcut((Join-Path $desktop 'VIctory.lnk'))
    $link.TargetPath = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
    $link.Arguments = "-NoProfile -ExecutionPolicy Bypass -STA -WindowStyle Hidden -File `"$(Join-Path $PSScriptRoot 'launcher-gui.ps1')`""
    $link.WorkingDirectory = $root
    $link.WindowStyle = 7
    $link.Description = 'The VIctory launcher'
    $link.Save()
    Say 'A shortcut named VIctory is on the desktop.'
})

$form.Add_FormClosing({
    param($sender, $e)
    if ($script:job) {
        if (-not (Ask "$($script:job.Name) is still running. Stop it and close?")) { $e.Cancel = $true; return }
        Stop-Job2
    }
    Save-Settings
})

Update-State
$timer.Start()
[void]$form.ShowDialog()
