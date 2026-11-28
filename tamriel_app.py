"""
Tamriel — pywebview entry point.

Run with:   python tamriel_app.py
Or double-click launch_app.bat
"""
import os
import sys

from nd import browser, config

# WebView2 (the Edge runtime pywebview uses on Windows) hangs at startup on
# some GPU drivers — the window paints once, then goes "Not Responding".
# Disabling GPU acceleration is the standard fix and costs nothing for a
# mostly-static UI. Default it on; respect an existing override so power
# users can re-enable GPU or add their own flags. The debug port is how the
# built-in Nexus window is driven (local only, like the Edge option).
os.environ["WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS"] = browser.webview2_args(
    os.environ.get("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS"), browser.builtin_port())

import webview

from nd.api import Api

# Keep cookies (the Nexus sign-in of the built-in browser) between runs, and
# let nexusmods.com open nxm:// links (MO2) without a prompt nobody answers.
_STORAGE = dict(private_mode=False, storage_path=str(browser.profile_dir("builtin")))
try:
    browser.allow_nxm_links(browser.profile_dir("builtin"))
except OSError:
    pass


def main():
    api = Api()
    window = webview.create_window(
        title="Tamriel",
        url=str(config.WEBUI_INDEX),
        js_api=api,
        width=1180,
        height=860,
        min_size=(960, 720),
        background_color="#0a0a0a",
        text_select=True,
    )
    api._window = window  # underscore-prefixed on purpose — see Api.__init__
    if '--smoke-test' in sys.argv:
        from nd.diagnostics import verify_window
        webview.start(lambda: verify_window(window), debug=False, **_STORAGE)
    else:
        webview.start(debug=False, **_STORAGE)


if __name__ == "__main__":
    main()
