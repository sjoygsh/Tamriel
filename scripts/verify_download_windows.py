"""Run one real app download in the interactive Windows desktop session.

Writes only application messages and completion metadata, never API keys or
signed NXM URIs. Starts/stops only its own window and download worker.
"""
import json
import os
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
os.environ.setdefault('WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS', '--disable-gpu')
import webview
from nd import config, persistence
from nd.api import Api

api = Api()
log = config.DATA_DIR / 'download-verification.log'
log.write_text('', encoding='utf-8')
original_log = api.log

def record(msg, tag='info'):
    with log.open('a', encoding='utf-8') as f:
        f.write(f'{tag}: {msg}\n')
    original_log(msg, tag)

api.log = record
window = webview.create_window('Tamriel — download verification', str(config.WEBUI_INDEX),
                              js_api=api, width=1180, height=860)
api._window = window

def verify():
    deadline = time.monotonic() + 600
    while time.monotonic() < deadline:
        try:
            if window.evaluate_js('Boolean(window.frontend && window.pywebview?.api)'):
                break
        except Exception:
            pass
        time.sleep(0.2)
    window.evaluate_js("document.getElementById('input').value='SkyUI';")
    api.start_download('SkyUI', skip_installed=False, skip_downloaded=False)
    while api._thread.is_alive() and time.monotonic() < deadline:
        time.sleep(1)
    if api._thread.is_alive():
        api.stop_download()
        api._thread.join(timeout=10)
    state = persistence.load_state()
    result = {'worker_finished': not api._thread.is_alive(), 'completed': '12604' in state.get('completed', []),
              'failed': state.get('failed', [])}
    (config.DATA_DIR / 'app-download-result.json').write_text(json.dumps(result,indent=2), encoding='utf-8')
    # Keep the verification window visible so the owner can inspect its log.

webview.start(verify)
