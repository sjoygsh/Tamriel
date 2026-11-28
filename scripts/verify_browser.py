"""Read-only diagnostics against Tamriel's dedicated Edge CDP session."""
import asyncio
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from nd import search
from playwright.async_api import async_playwright

async def main():
    async with async_playwright() as p:
        browser = await p.chromium.connect_over_cdp('http://127.0.0.1:9222')
        ctx = browser.contexts[0]
        page = await ctx.new_page()
        try:
            # Never capture an existing account/API-key tab.
            await page.goto('https://www.nexusmods.com/skyrimspecialedition', wait_until='domcontentloaded')
            print(json.dumps({'title': await page.title(), 'signed_in': await search.is_logged_in(page)}))
            for query in ('SkyUI', 'Immersive Citizens'):
                print(json.dumps({'query':query, 'candidates':await search.search_candidates(page, query)}))
            await page.screenshot(path=str(Path(__file__).resolve().parents[1] / 'data' / 'nexus-browser.png'))
        finally:
            await page.close()

asyncio.run(main())
