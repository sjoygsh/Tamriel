"""Command-line access to the same MO2 installer used by Tamriel.

Default and --dry-run only preview. --archive installs one chosen archive;
FOMOD and root-game installers are left to MO2. Existing mods are preserved.
"""
import argparse
import json
from nd import installer


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--archive', help='Archive basename in the configured Downloads folder')
    parser.add_argument('--mod-id', type=int, help='Select downloaded archives by Nexus mod ID')
    parser.add_argument('--dry-run', action='store_true', help='Preview only')
    parser.add_argument('--fomod-only', action='store_true', help='List FOMOD installers for manual review')
    parser.add_argument('--enable', action='store_true', help='Enable newly installed mods in the configured profile')
    args = parser.parse_args()
    rows = [installer.inspect_archive(args.archive)] if args.archive else installer.preview()
    if args.mod_id:
        rows = [row for row in rows if row.get('mod_id') == args.mod_id]
    if args.fomod_only:
        rows = [row for row in rows if 'FOMOD' in row['status']]
    install = bool(args.archive or args.mod_id) and not args.dry_run and not args.fomod_only
    failed = False
    for row in rows:
        if install and row['status'] == 'ready':
            try:
                row = installer.install(row['archive'], args.enable)
            except Exception as exc:
                row['status'] = f'error: {exc}'
        failed |= row['status'].startswith('error:')
        print(json.dumps(row, ensure_ascii=False))
    return int(failed)


if __name__ == '__main__':
    raise SystemExit(main())
