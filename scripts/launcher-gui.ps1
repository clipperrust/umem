# The VIctory launcher in a small window (start it with VIctory-GUI.cmd): the game folder, the
# build, and buttons to play, prepare the shaders, make a test run or build. Each runs in a console
# window of its own, which stays open afterwards so that what it said can be read. The functions
# and the kept game folder are those of launcher.ps1 (the menu in a console).
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
[System.Windows.Forms.Application]::EnableVisualStyles()
# The console behind the window is hidden: an error that stops the script is shown instead.
trap {
    [void][System.Windows.Forms.MessageBox]::Show("The launcher stopped: $_`r`n`r`nscripts\launcher.ps1 (VIctory.cmd) is the same in a console.", 'VIctory')
    exit 1
}

# Get-Build, Get-GameDir, $root, $play, $home_, $saved, $exeName (its menu does not run).
. (Join-Path $PSScriptRoot 'launcher.ps1')
$menu = Join-Path $PSScriptRoot 'launcher.ps1'
$runs = Join-Path $home_ 'runs'

function Q([string]$s) { "'" + ($s -replace "'", "''") + "'" }

# A console window of its own running `command` (encoded: no quoting of paths to get wrong).
function Start-Console([string]$command) {
    $encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($command))
    Start-Process -FilePath 'powershell.exe' -ArgumentList "-NoProfile -ExecutionPolicy Bypass -NoExit -EncodedCommand $encoded"
}

function Say([string]$text) { [void][System.Windows.Forms.MessageBox]::Show($text, 'VIctory') }

# The build and the game's executable, or $null after saying what is missing.
function Get-Checked {
    $build = Get-Build
    if (-not $build) { Say 'VIctory is not built yet: press Build first (it needs the Rust toolchain and the MSVC build tools).'; return $null }
    $dir = Get-GameDir
    if (-not $dir) { Say "Choose the folder of your own copy of the game first (the one with $exeName)."; return $null }
    return @{ Build = $build; Exe = (Join-Path $dir $exeName) }
}

$form = New-Object System.Windows.Forms.Form
$form.Text = 'VIctory'
$form.ClientSize = New-Object System.Drawing.Size(560, 362)
$form.FormBorderStyle = 'FixedDialog'
$form.MaximizeBox = $false
$form.StartPosition = 'CenterScreen'

function Add-At($control, [int]$x, [int]$y, [int]$w, [int]$h) {
    $control.Location = New-Object System.Drawing.Point($x, $y)
    $control.Size = New-Object System.Drawing.Size($w, $h)
    $form.Controls.Add($control)
    return $control
}

$l = Add-At (New-Object System.Windows.Forms.Label) 12 16 90 20
$l.Text = 'Game folder'
$folder = Add-At (New-Object System.Windows.Forms.TextBox) 104 13 336 22
$folder.ReadOnly = $true
$browse = Add-At (New-Object System.Windows.Forms.Button) 450 11 98 26
$browse.Text = 'Choose...'

$buildLabel = Add-At (New-Object System.Windows.Forms.Label) 12 50 428 20
$buildButton = Add-At (New-Object System.Windows.Forms.Button) 450 45 98 26
$buildButton.Text = 'Build'

$safe = Add-At (New-Object System.Windows.Forms.CheckBox) 12 84 110 22
$safe.Text = 'Safe mode'
$rays = Add-At (New-Object System.Windows.Forms.CheckBox) 128 84 110 22
$rays.Text = 'Ray tracing'
$l = Add-At (New-Object System.Windows.Forms.Label) 300 87 90 20
$l.Text = 'Shaders for'
$gpu = Add-At (New-Object System.Windows.Forms.ComboBox) 392 84 156 22
$gpu.DropDownStyle = 'DropDownList'
[void]$gpu.Items.AddRange(@('auto', 'nvidia', 'amd'))
$gpu.SelectedIndex = 0

$playButton = Add-At (New-Object System.Windows.Forms.Button) 12 122 128 40
$playButton.Text = 'Play'
$prepareButton = Add-At (New-Object System.Windows.Forms.Button) 148 122 128 40
$prepareButton.Text = 'Prepare shaders'
$testButton = Add-At (New-Object System.Windows.Forms.Button) 284 122 128 40
$testButton.Text = 'Test run'
$runsButton = Add-At (New-Object System.Windows.Forms.Button) 420 122 128 40
$runsButton.Text = 'Open test runs'
$hook = Add-At (New-Object System.Windows.Forms.CheckBox) 284 166 264 22
$hook.Text = 'with the allocator hook (new)'
$plan = Add-At (New-Object System.Windows.Forms.CheckBox) 12 166 264 22
$plan.Text = 'memory plan test: two runs (new)'

$help = Add-At (New-Object System.Windows.Forms.Label) 12 198 536 156
$help.Text = "Play: the game with the usual settings (Safe mode: without the newest, faster ways; try it when something is wrong).`r`n`r`n" +
    "Prepare shaders: every shader translated ahead of time, before the first run ('auto' is this PC's GPU). It can be stopped and go on later.`r`n`r`n" +
    "Test run: one run that measures memory and maps the game's code. Play about ten minutes, most of it in the open world, then quit the game: " +
    "its log is saved under $runs (look it over before you send it: it can hold paths of your PC). " +
    "With the allocator hook: the same, and code of ours counts every block the game's heaps hand out; make a plain test run first. " +
    "Memory plan test: two runs at the same place, the second puts the game's memory where the first learned it should live."

function Update-State {
    $dir = Get-GameDir
    $folder.Text = $(if ($dir) { $dir } else { '(not chosen yet)' })
    $build = Get-Build
    $buildLabel.Text = $(if ($build) { "Build: target\$build" } else { 'Build: not built yet' })
}

$browse.Add_Click({
    $dialog = New-Object System.Windows.Forms.FolderBrowserDialog
    $dialog.Description = "The folder of your own copy of the game (the one with $exeName)"
    if ($dialog.ShowDialog($form) -ne 'OK') { return }
    if (-not (Test-Path (Join-Path $dialog.SelectedPath $exeName))) { Say "No $exeName in $($dialog.SelectedPath)."; return }
    New-Item -ItemType Directory -Force $home_ | Out-Null
    Set-Content -Path $saved -Value $dialog.SelectedPath
    Update-State
})

$buildButton.Add_Click({
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) { Say 'cargo was not found. Install the Rust toolchain and the MSVC build tools (README.md, "How to run it").'; return }
    Start-Console "Set-Location $(Q $root); cargo build --locked --profile diag -p victory --features diagnostics"
})

$playButton.Add_Click({
    $ready = Get-Checked
    if (-not $ready) { return }
    $command = "& $(Q $play) -Exe $(Q $ready.Exe) -Build $($ready.Build)"
    if ($safe.Checked) { $command += ' -Safe' }
    if ($rays.Checked) { $command += ' -RayTracing' }
    Start-Console $command
})

$prepareButton.Add_Click({
    $ready = Get-Checked
    if (-not $ready) { return }
    Start-Console "& $(Q $play) -Prepare -Exe $(Q $ready.Exe) -Build $($ready.Build) -Gpu $($gpu.SelectedItem)"
})

$testButton.Add_Click({
    if (-not (Get-Checked)) { return }
    # The console launcher's test run (choice 4, 7 with the hook, 8 the plan test): it saves the folder and opens it.
    Start-Console "& $(Q $menu) $(if ($plan.Checked) { '8' } elseif ($hook.Checked) { '7' } else { '4' })"
})

$runsButton.Add_Click({
    New-Item -ItemType Directory -Force $runs | Out-Null
    Start-Process explorer.exe $runs
})

# The build may finish in its console window meanwhile.
$timer = New-Object System.Windows.Forms.Timer
$timer.Interval = 2000
$timer.Add_Tick({ Update-State })
$timer.Start()
Update-State
[void]$form.ShowDialog()
$timer.Stop()
