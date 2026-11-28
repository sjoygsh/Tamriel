"""Run a PowerShell script on a Windows test PC over SSH.

Usage: TAMRIEL_WINDOWS_HOST=<ssh host alias> .venv/bin/python scripts/windows_remote.py path/to/script.ps1
Never prints script contents; callers must avoid emitting secrets remotely.
"""
import base64
import os
import subprocess
import sys
from pathlib import Path

if __name__ == "__main__":
    host = os.environ.get("TAMRIEL_WINDOWS_HOST") or sys.exit("set TAMRIEL_WINDOWS_HOST to the SSH host alias")
    source = "$ProgressPreference='SilentlyContinue'\n" + Path(sys.argv[1]).read_text()
    encoded = base64.b64encode(source.encode("utf-16le")).decode()
    raise SystemExit(subprocess.call([
        "ssh", "-o", "BatchMode=yes", "-o", "ConnectTimeout=10", host,
        "powershell -NoProfile -NonInteractive -EncodedCommand " + encoded,
    ]))
