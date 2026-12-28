"""Prints the license texts of everything inside the roundtwo program for one target.

    python3 licenses/bundle.py x86_64-unknown-linux-musl > THIRD-PARTY-LICENSES.txt

Most texts come from the crates themselves. The .txt files here cover what ships without one.
Rust's standard library has its own notice, which the release workflow copies next to this file.
"""

import json
import re
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).parent
SHARED = {"objc2-encode": "objc2", "objc2-foundation": "objc2"}


def cargo(*args):
    return subprocess.run(["cargo", *args, "--locked"], check=True, capture_output=True, encoding="utf-8").stdout


def texts(name, folder):
    own = HERE / f"{SHARED.get(name, name)}.txt"
    found = [own] if own.is_file() else []
    # libwebp-sys keeps the C library it builds in vendor/.
    for place in (folder, folder / "vendor"):
        found += sorted(p for p in place.glob("*") if re.match(r"licen[sc]e|copying|patents|notice", p.name, re.I))
    # Most crates offer MIT or Apache. One of them is enough, but Unicode's terms come on top.
    mit = [p for p in found if re.search("mit|unicode", p.name, re.I)]
    return [p.read_text("utf-8").strip() for p in mit or found]


target = sys.argv[1]
tree = cargo("tree", "-e", "normal", "--target", target, "--prefix", "none", "--format", "{p}")
used = {tuple(line.split()[:2]) for line in tree.splitlines() if line}
packages = json.loads(cargo("metadata", "--format-version", "1"))["packages"]

parts = {(HERE / "gabarito.txt").read_text("utf-8").strip(): ["Gabarito font"]}
if "musl" in target:
    parts[(HERE / "musl.txt").read_text("utf-8").strip()] = ["musl C library"]
for package in sorted(packages, key=lambda p: (p["name"], p["version"])):
    name, version = package["name"], package["version"]
    if name == "roundtwo" or (name, f"v{version}") not in used:
        continue
    found = texts(name, Path(package["manifest_path"]).parent)
    if not found:
        sys.exit(f"{name} {version} ships no license text. Add it as licenses/{name}.txt")
    for text in found:
        parts.setdefault(text, []).append(f"{name} {version}")

sys.stdout.reconfigure(encoding="utf-8")
print("Roundtwo includes the software below. Each license applies to what is listed above it.")
for text, names in parts.items():
    print(f"\n{'=' * 80}\n{chr(10).join(names)}\n{'-' * 80}\n\n{text}")
