#!/usr/bin/env python3
"""Lists the manifests of the Rust crates the clutches build, those their
`[native.rust]` names, for `cargo deny`: each has its own lockfile.

    python3 -I scripts/rust-clutch-crates.py [--json EXTRA...]

With `--json`, prints one JSON list of EXTRA and then the crates, for a CI
matrix. Fails when `.github/dependabot.yml` leaves a crate out.
"""

import glob
import json
import os
import re
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def crates():
    """Each crate's directory, relative to the checkout."""
    found = []
    for manifest in sorted(glob.glob(os.path.join(ROOT, "clutch", "*", "clutch.toml"))):
        section = ""
        with open(manifest, encoding="utf-8") as file:
            for line in file:
                line = line.strip()
                if line.startswith("["):
                    section = line
                    continue
                named = re.match(r'crate\s*=\s*"([^"]+)"', line)
                if section == "[native.rust]" and named:
                    clutch = os.path.relpath(os.path.dirname(manifest), ROOT)
                    found.append(f"{clutch}/{named.group(1)}".replace(os.sep, "/"))
    return found


def main():
    found = crates()
    with open(os.path.join(ROOT, ".github", "dependabot.yml"), encoding="utf-8") as file:
        proposed = set(re.findall(r"^\s*directory: /(\S+)\s*$", file.read(), re.MULTILINE))
    missing = [crate for crate in found if crate not in proposed]
    if missing:
        sys.exit(f".github/dependabot.yml leaves out: {', '.join(missing)}")
    manifests = [f"{crate}/Cargo.toml" for crate in found]
    if sys.argv[1:2] == ["--json"]:
        print(json.dumps(sys.argv[2:] + manifests))
    else:
        print("\n".join(manifests))


if __name__ == "__main__":
    main()
