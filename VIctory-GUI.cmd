@echo off
rem The VIctory launcher window (scripts\launcher-gui.ps1): build, options, play, test runs, all in
rem the window, no console. VIctory.cmd is the same as a menu in a console.
start "" powershell.exe -NoProfile -ExecutionPolicy Bypass -STA -WindowStyle Hidden -File "%~dp0scripts\launcher-gui.ps1"
