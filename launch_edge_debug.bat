@echo off
setlocal
cd /d "%~dp0"
if not exist ".venv\Scripts\python.exe" (
    echo Set up the project .venv first. See README.md.
    pause
    exit /b 1
)
".venv\Scripts\python.exe" -c "from pathlib import Path; from nd import config, edge; raise SystemExit(0 if edge.ensure_edge(int(config.settings['edge_debug_port']), user_data_dir=Path(config.settings['edge_debug_profile']), exe_override=config.settings.get('edge_path') or None) else 1)"
if errorlevel 1 pause
