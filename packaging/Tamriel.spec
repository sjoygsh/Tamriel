# Build on Windows: .venv\Scripts\python -m PyInstaller packaging\Tamriel.spec
from pathlib import Path
from PyInstaller.utils.hooks import collect_all

root = Path(SPECPATH).parent
binaries, datas, hiddenimports = [], [(str(root / 'webui'), 'webui')], []
for package in ('webview', 'playwright', 'rapidfuzz', 'requests', 'lz4'):
    pd, pb, ph = collect_all(package, include_py_files=False, filter_submodules=lambda name: not any(part in {'tests', 'test', 'testing'} for part in name.split('.')), exclude_datas=['**/tests', '**/test', '**/testing'])
    datas += pd
    binaries += pb
    hiddenimports += ph
# Optional ML dependencies are collected when installed in the build environment.
for package in ('onnxruntime', 'tokenizers', 'numpy', 'lightgbm'):
    try:
        __import__(package)
    except ImportError:
        continue
    pd, pb, ph = collect_all(package, include_py_files=False, filter_submodules=lambda name: not any(part in {'tests', 'test', 'testing'} for part in name.split('.')), exclude_datas=['**/tests', '**/test', '**/testing'])
    datas += pd
    binaries += pb
    hiddenimports += ph
model = root / 'nd' / 'models'
if model.exists():
    datas.append((str(model), 'nd/models'))
a = Analysis([str(root / 'tamriel_app.py')], pathex=[str(root)],
             binaries=binaries, datas=datas, hiddenimports=hiddenimports,
             hookspath=[], runtime_hooks=[], excludes=['torch', 'tensorflow', 'sentence_transformers', 'pytest', 'IPython', 'notebook'],
             noarchive=False)
pyz = PYZ(a.pure)
exe = EXE(pyz, a.scripts, a.binaries, a.datas, [], name='Tamriel',
          debug=False, bootloader_ignore_signals=False, strip=False, upx=False,
          console=False, disable_windowed_traceback=False,
          icon=str(root / 'packaging' / 'icon.ico'))
