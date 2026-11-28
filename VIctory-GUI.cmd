@echo off
rem The VIctory launcher in a small window (scripts\launcher-gui.ps1); VIctory.cmd is the same
rem as a menu in a console.
start "" powershell.exe -NoProfile -ExecutionPolicy Bypass -STA -WindowStyle Hidden -File "%~dp0scripts\launcher-gui.ps1"
