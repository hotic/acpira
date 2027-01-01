"""Refresh checked-in Shields SVGs (badge-maker CLI) and Marketplace PNGs (librsvg)."""

import argparse
import json
import re
import subprocess
from pathlib import Path

BADGES = Path(__file__).resolve().parents[2] / 'media/readme/badges'


def fetch(url, *options):
    return json.loads(subprocess.check_output([
        'curl', '-fsSL', '--retry', '2', '--max-time', '20', *options, url,
    ]))


def version(value):
    if not isinstance(value, str) or not re.fullmatch(r'v?[0-9]+\.[0-9]+\.[0-9]+', value):
        raise ValueError(f'Unexpected stable version: {value!r}')
    return 'v' + value.removeprefix('v')


def vscode_version():
    gallery = fetch(
        'https://marketplace.visualstudio.com/_apis/public/gallery/extensionquery',
        '-H', 'Accept: application/json;api-version=7.2-preview.1',
        '-H', 'Content-Type: application/json', '--data-binary', json.dumps({
            'filters': [{'criteria': [{'filterType': 7, 'value': 'hotic.acpira'}], 'pageSize': 1}],
            'flags': 1 | 16,  # Include versions and their pre-release properties.
        }),
    )
    [extension] = gallery['results'][0]['extensions']
    if (extension['publisher']['publisherName'], extension['extensionName']) != ('hotic', 'acpira'):
        raise ValueError('Unexpected VS Code Marketplace extension')
    for entry in extension['versions']:
        if not any(p['key'] == 'Microsoft.VisualStudio.Code.PreRelease' and p['value'].lower() == 'true'
                   for p in entry['properties']):
            return version(entry['version'])
    raise ValueError('No stable VS Code Marketplace version found')


def badge(name, label, value, color):
    path = BADGES / f'{name}.svg'
    png = path.with_suffix('.png')
    svg = subprocess.check_output(['badge', label, value, color, '@flat']).rstrip(b'\n')
    if path.exists() and path.read_bytes() == svg and png.exists():
        return
    # VS Code Marketplace restricts SVG hosts. Rasterize the same art for its README.
    pixels = subprocess.check_output(['rsvg-convert', '--zoom=3'], input=svg)
    path.write_bytes(svg)
    png.write_bytes(pixels)
    print(f'{name}: {label}: {value}')


def main():
    parser = argparse.ArgumentParser(description='Refresh README version badges.')
    parser.add_argument(
        '--allow-partial',
        action='store_true',
        help='Update badges even when GitHub Release, VS Code and JetBrains versions differ.',
    )
    args = parser.parse_args()

    # Validate all sources before replacing any checked-in badge.
    release = version(fetch('https://api.github.com/repos/hotic/acpira/releases/latest')['tag_name'])
    updates = fetch('https://plugins.jetbrains.com/api/plugins/34192/updates?size=100')
    stable = next(u for u in updates if u['approve'] and u['listed'] and not u['channel'])
    plugin = version(stable['version'])
    vscode = vscode_version()
    # Wait until every channel shows the same release so each release produces one badge commit.
    if not args.allow_partial and len({release, vscode, plugin}) != 1:
        print(f'Waiting for aligned versions (release={release}, vscode={vscode}, jetbrains={plugin}); skipping.')
        return
    badge('release', 'Release', release, '#2F81F7')
    badge('vscode', 'VS Code', vscode, '#6F42C1')
    badge('jetbrains', 'JetBrains', plugin, '#FE315D')


if __name__ == '__main__':
    main()
