@echo off
setlocal
cd /d "%~dp0"
if not exist ".venv\Scripts\python.exe" (
    echo Set up the project .venv first. See README.md.
    pause
    exit /b 1
)
".venv\Scripts\python.exe" mo2_installer.py %*
pause
