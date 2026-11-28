@echo off
rem The VIctory launcher: a menu to play, prepare the shaders, or make a test run whose
rem log is saved to send (scripts\launcher.ps1). "VIctory.cmd 4" starts the test run directly.
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\launcher.ps1" %*
if errorlevel 1 pause
