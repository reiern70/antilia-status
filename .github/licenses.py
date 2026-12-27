"""Writes the licenses of the crates the program is built from, which whoever gets the binary must get too.

Usage: licenses.py <target>, in the repository, with the crates downloaded (cargo fetch).
"""

import json
import pathlib
import subprocess
import sys

data = json.loads(
    subprocess.check_output(["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", sys.argv[1]])
)
packages = {package["id"]: package for package in data["packages"]}
nodes = {node["id"]: node for node in data["resolve"]["nodes"]}
root = data["resolve"]["root"]

# What the binary holds: neither the crates of the tests nor those that only build it.
found, waiting = set(), [root]
while waiting:
    for dep in nodes[waiting.pop()]["deps"]:
        if dep["pkg"] not in found and any(kind["kind"] is None for kind in dep["dep_kinds"]):
            found.add(dep["pkg"])
            waiting.append(dep["pkg"])

print("The binary of Antilia Status holds the crates below, each under its own license, besides the standard library")
print("of Rust (MIT or Apache-2.0, https://www.rust-lang.org), musl (MIT, https://musl.libc.org) and SQLite, which is")
print("in the public domain.")
names, texts = [], {}
for package in sorted((packages[id] for id in found), key=lambda package: (package["name"], package["version"])):
    name = f"{package['name']} {package['version']}"
    names.append(f"{name}: {package['license'] or 'its own'}, {package['repository'] or 'https://crates.io'}")
    for file in sorted(pathlib.Path(package["manifest_path"]).parent.iterdir()):
        if file.is_file() and file.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "COPYRIGHT")):
            texts.setdefault(file.read_text(errors="replace").strip(), []).append(name)
print()
print("\n".join(names))
# Many crates share a text: each is written once.
for text, holders in texts.items():
    print(f"\n{'=' * 100}\n{', '.join(dict.fromkeys(holders))}\n\n{text}")
