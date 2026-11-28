"""Exercise 7-Zip and MO2 profile integration on an isolated real archive copy."""
import hashlib
import json
import shutil
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from nd import config, installer

root = config.DATA_DIR / 'installer-verification'
root.mkdir(exist_ok=True)
source = next(config.downloads_dir().glob('SkyUI*.7z'))
real_profile = Path(config.settings['modlist_path'])
before = hashlib.sha256(real_profile.read_bytes()).hexdigest()
downloads, mods = root / 'downloads', root / 'mods'
downloads.mkdir(exist_ok=True)
mods.mkdir(exist_ok=True)
archive = downloads / source.name
shutil.copy2(source, archive)
Path(str(archive)+'.meta').write_text('[General]\nmodID=12604\nmodName=SkyUI Verification\n')
profile = root / 'modlist.txt'
profile.write_text('# Isolated verification profile\n')
config.settings.update(downloads_dir=str(downloads), mods_dir=str(mods), modlist_path=str(profile))
item = installer.inspect_archive(archive.name)
result = installer.install(archive.name)
record = {'inspection':item['status'], 'installation':result['status'],
          'plugin_present': (mods/'SkyUI Verification'/'SkyUI_SE.esp').is_file(),
          'profile_entry': '-SkyUI Verification' in profile.read_text(),
          'backup_created': bool(list(root.glob('modlist.txt.*.bak'))),
          'real_profile_unchanged': hashlib.sha256(real_profile.read_bytes()).hexdigest() == before}
(root/'result.json').write_text(json.dumps(record,indent=2))
print(json.dumps(record))
if not all(record[k] for k in ('plugin_present','profile_entry','backup_created','real_profile_unchanged')):
    raise SystemExit(1)
