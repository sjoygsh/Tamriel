"""Bounded native UI/bridge smoke check for the Windows executable."""
import json
import time

from . import config, semantic


def verify_window(window):
    report = {'passed': False}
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
        preview = None
        while time.monotonic() < deadline:
            preview = window.evaluate_js('window.__bridgeResult || null')
            if preview:
                break
            time.sleep(0.2)
        checks = window.evaluate_js("({tabs:document.querySelectorAll('.tab-btn').length,install:!!document.getElementById('install-list'),settings:!!document.getElementById('set-modlist'),"
                                    "tools:!!document.getElementById('tab-tools'),skyrim:!!document.getElementById('tab-skyrim'),"
                                    "bridge:['tools_check_masters','skyrim_status','open_nexus_window','open_tabs','install_all'].every(n => typeof window.pywebview.api[n] === 'function')})")
        try:
            import lz4.block, lz4.frame  # noqa: F401  (BSA archives, Firefox tabs)
            checks['lz4'] = True
        except ImportError:
            checks['lz4'] = False
        report = {'passed': preview == {'total': 1, 'need_search': 1} and checks['tabs'] == 6 and checks['install'] and checks['settings']
                  and checks['tools'] and checks['skyrim'] and checks['bridge'] and checks['lz4'],
                  'bridge_preview': preview, 'ui': checks, 'webui_exists': config.WEBUI_INDEX.is_file(),
                  'semantic_available': semantic.status()['available']}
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
    except Exception as exc:
        report = {'passed': False, 'error': str(exc)}
    finally:
        (config.DATA_DIR / 'native-smoke.json').write_text(json.dumps(report, indent=2), encoding='utf-8')
        window.destroy()
