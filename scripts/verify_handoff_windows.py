"""Bounded interactive diagnostic for the real browser→NXM→MO2 handoff."""
import asyncio
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from nd import config, downloader, nexus_api
from playwright.async_api import async_playwright

path = config.DATA_DIR / 'handoff-verification.log'
path.write_text('', encoding='utf-8')

def log(message, tag='info'):
    with path.open('a', encoding='utf-8') as out:
        out.write(f'{tag}: {message}\n')

async def main():
    best = nexus_api.select_best_file(nexus_api.get_mod_files(12604))
    config.settings['download_timeout'] = 180
    async with async_playwright() as pw:
        browser = await pw.chromium.connect_over_cdp('http://127.0.0.1:9222')
        page = await browser.contexts[0].new_page()
        result = await downloader.download_file(page, 12604, best['file_id'], 'SkyUI', log=log)
        (config.DATA_DIR / 'handoff-result.json').write_text(json.dumps({'success':result,'file_id':best['file_id']}), encoding='utf-8')
        await page.close()

try:
    asyncio.run(main())
except Exception as exc:
    # Do not emit potentially credential-bearing browser exception messages.
    log(f'Diagnostic failed ({type(exc).__name__})', 'fail')
