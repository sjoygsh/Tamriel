# Contributing to Tamriel

Thanks for helping. Bug reports and ideas go in
[Issues](https://github.com/sjoygsh/Tamriel/issues); code goes in pull requests.

## Set up

The app runs on Windows; the tests run anywhere.

```bash
python -m venv .venv
.venv/bin/pip install -r requirements.txt pytest      # Windows: .venv\Scripts\pip
.venv/bin/python -m pytest -q                          # no network or browser needed
```

On Windows, `launch_app.bat` starts the app from source and `build_windows.bat`
builds `dist\Tamriel.exe`. GitHub Actions runs the tests and builds the exe on
every push and pull request.

## Where it fails most

Bug reports carry a "Failed at" answer and, usually, the app's **copy report**
text. `python scripts/issue_stats.py` (needs the `gh` CLI) counts them across
all issues: by stage, by reason, by mod and by setup. Start with whatever tops
that list.

## Ground rules

- Read [`CLAUDE.md`](CLAUDE.md) first: it maps the code and lists the
  **hard-won fixes** — behaviours that broke before and must not regress.
  A change that touches one needs a test that guards it.
- Never commit API keys, cookies, signed `nxm://` links, mod archives or
  anything from `data/` (it is git-ignored for that reason).
- Tamriel uses the free Slow download flow, one file at a time, through a page
  the user signed into themselves. Changes that bypass Nexus's download page,
  its rate limits or its bot check will not be merged.
- Never test against your real MO2 profile: use a throwaway mods folder and
  `modlist.txt`.
- Keep pull requests focused, with tests, and describe what you checked on
  Windows if the change touches the browser, MO2 or the installer.

By contributing you agree that your contribution is licensed under the MIT
License.
