"""Native pywebview bridge verification in an interactive Windows session.

Creates and closes only its own test window. Writes a credential-free report.
"""
import json
import os
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
os.environ.setdefault('WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS', '--disable-gpu')
import webview
from nd import config
from nd.api import Api

api = Api()
window = webview.create_window('Tamriel — verification', str(config.WEBUI_INDEX),
                              js_api=api, width=1180, height=860)
api._window = window


def verify():
    result = {'passed': False}
    try:
        deadline = time.monotonic() + 30
        while time.monotonic() < deadline:
            try:
                if window.evaluate_js('Boolean(window.pywebview?.api?.preview && window.frontend)'):
                    break
            except Exception:
                pass
            time.sleep(0.2)
        window.evaluate_js("window.pywebview.api.preview('SkyUI').then(r => window.__bridgeResult = r)")
        while time.monotonic() < deadline:
            result = window.evaluate_js('window.__bridgeResult || null')
            if result:
                break
            time.sleep(0.2)
        checks = window.evaluate_js("({tabs:document.querySelectorAll('.tab-btn').length,install:!!document.getElementById('install-list'),settings:!!document.getElementById('set-modlist')})")
        try:
            import ctypes
            from System.Drawing import Bitmap, Graphics
            from System.Drawing.Imaging import ImageFormat
            form = window.native
            bitmap = Bitmap(form.Width, form.Height)
            graphics = Graphics.FromImage(bitmap)
            hdc = graphics.GetHdc()
            ctypes.windll.user32.PrintWindow(int(form.Handle.ToInt64()), int(hdc.ToInt64()), 2)
            graphics.ReleaseHdc(hdc)
            bitmap.Save(str(config.DATA_DIR / 'native-app.png'), ImageFormat.Png)
            graphics.Dispose()
            bitmap.Dispose()
        except Exception:
            pass
        result = {'passed': result == {'total': 1, 'need_search': 1} and checks['tabs'] == 4 and checks['install'] and checks['settings'],
                  'bridge_preview': result, 'ui': checks, 'webui_exists': config.WEBUI_INDEX.is_file()}
    except Exception as exc:
        result = {'passed': False, 'error': str(exc)}
    finally:
        (config.DATA_DIR / 'native-smoke.json').write_text(json.dumps(result, indent=2), encoding='utf-8')
        window.destroy()

webview.start(verify)
