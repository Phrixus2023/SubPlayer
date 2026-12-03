@echo off
rem Launch the Rust player and keep the console open after it exits,
rem so a startup failure does not vanish with the window.
setlocal
cd /d "%~dp0.."

set "JOB=%~1"
if "%JOB%"=="" set "JOB=98de17bafa90"
set "SUBT_MPV_DLL=%CD%\vendor\mpv\libmpv-2.dll"

echo [run-player] cwd  = %CD%
echo [run-player] job  = %JOB%
echo [run-player] dll  = %SUBT_MPV_DLL%
if not exist "%SUBT_MPV_DLL%" echo [run-player] WARNING: libmpv-2.dll not found
if not exist "rust\player\target\release\subtrans-player.exe" echo [run-player] WARNING: exe not found
echo.

"rust\player\target\release\subtrans-player.exe" --workbench %JOB%

set "RC=%errorlevel%"
echo.
echo [run-player] player exited, code=%RC%
pause
