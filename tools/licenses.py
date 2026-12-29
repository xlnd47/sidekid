#!/usr/bin/env python3
"""Prints the licences of everything that ends up in Sidekid, for THIRD_PARTY_LICENSES.txt in the app.

With `--cisco`: for the ready-made downloads, which get the codec from Cisco."""
import collections
import json
import pathlib
import subprocess
import sys

NAMES = ("license", "licence", "copying", "notice", "copyright", "unlicense")


# Only what we build for: the Mac app and the program for Windows.
TARGETS = ("aarch64-apple-darwin", "x86_64-apple-darwin", "x86_64-pc-windows-gnu")


def main():
    only = [part for target in TARGETS for part in ("--filter-platform", target)]
    command = ["cargo", "metadata", "--format-version", "1", "--locked", *only]
    out = subprocess.run(command, capture_output=True, check=True)
    data = json.loads(out.stdout)
    ours = set(data["workspace_members"])
    texts = collections.defaultdict(list)
    for package in sorted(data["packages"], key=lambda p: (p["name"], p["version"])):
        if package["id"] in ours:
            continue
        name = f'{package["name"]} {package["version"]} ({package["license"] or "see below"})'
        folder = pathlib.Path(package["manifest_path"]).parent
        files = [f for f in sorted(folder.iterdir()) if f.is_file() and f.name.lower().startswith(NAMES)]
        # The video codec keeps its own licence next to its C++ source.
        files += sorted(folder.glob("upstream/LICENSE"))
        found = "\n\n".join(f.read_text(errors="replace").strip() for f in files)
        texts[found or f'Licence: {package["license"]}. {package["repository"] or ""}'].append(name)
    here = pathlib.Path(__file__).parent.parent
    print("Sidekid itself (https://github.com/xlnd47/sidekid):\n\n" + (here / "LICENSE").read_text())
    print("For the windows, Slint is used under its Royalty-free licence 2.0. Made with Slint: https://slint.dev\n")
    if "--cisco" in sys.argv:
        print("For the picture, Sidekid fetches this from Cisco:\n\n" + (here / "codec/CISCO_LICENSE.txt").read_text())
    print("Sidekid is built with the software below. Thank you to everyone who made it.")
    for text, names in sorted(texts.items(), key=lambda t: t[1][0]):
        print("\n" + "=" * 100 + "\n" + "\n".join(names) + "\n" + "-" * 100 + "\n" + text)


main()
