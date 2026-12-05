@echo off
chcp 65001 >nul
cd /d "%~dp0.."
set "PY=python"
if exist ".venv\Scripts\python.exe" set "PY=.venv\Scripts\python.exe"
"%PY%" scripts\start.py %*
set "RC=%ERRORLEVEL%"
if "%~1"=="" pause
if not "%~1"=="" if not "%RC%"=="0" pause
exit /b %RC%
