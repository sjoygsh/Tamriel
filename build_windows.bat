@echo off
setlocal
cd /d "%~dp0"
".venv\Scripts\python.exe" -m PyInstaller --noconfirm packaging\Tamriel.spec
if errorlevel 1 exit /b 1
echo Built dist\Tamriel.exe
