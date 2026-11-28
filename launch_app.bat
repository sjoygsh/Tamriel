@echo off
setlocal
cd /d "%~dp0"
if exist ".venv\Scripts\pythonw.exe" (
    start "" ".venv\Scripts\pythonw.exe" "tamriel_app.py"
    exit /b
)
echo Create the project environment first:
echo   py -3 -m venv .venv
echo   .venv\Scripts\python -m pip install -r requirements.txt
echo Then run launch_app.bat again.
pause
exit /b 1
