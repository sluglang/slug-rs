"""The `slug-arcade` clutch the evaluation uses, now that it lives in its own
repository: the published 0.11.2 archive, the code this repository held, so
that runs stay comparable with earlier ones. It is downloaded once into
`eval/agent/.cache/` and unpacked as a clutch directory.
"""

import hashlib
import os
import shutil
import tempfile
import urllib.request
import zipfile
from pathlib import Path

URL = "https://github.com/sluglang/slug-rs/releases/download/v0.11.2/slug-arcade-0.11.2.clutch"
SHA256 = "a3d7dc067c21ae30af8f7906c7f88965a7acbe4f0c0e5d7241bd69761c805343"

REPO = Path(__file__).resolve().parents[3]
CACHE = REPO / "eval" / "agent" / ".cache"


def clutch():
    """The unpacked `slug-arcade.clutch` directory."""
    target = CACHE / SHA256 / "slug-arcade.clutch"
    if target.is_dir():
        return target
    target.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=target.parent) as directory:
        archive = Path(directory) / "archive"
        urllib.request.urlretrieve(URL, archive)
        if hashlib.sha256(archive.read_bytes()).hexdigest() != SHA256:
            raise SystemExit(f"{URL} does not have the expected hash")
        unpacked = Path(directory) / "unpacked"
        with zipfile.ZipFile(archive) as packed:
            packed.extractall(unpacked)
        try:
            os.rename(unpacked, target)
        except OSError:
            # Another run unpacked it first.
            if not target.is_dir():
                raise
    return target


def home():
    """A Slug home holding this checkout's `lib/` and clutches, and the arcade
    clutch, for grading a program that imports `slug.arcade`."""
    arcade = clutch()
    directory = CACHE / "home"
    (directory / "clutch").mkdir(parents=True, exist_ok=True)
    links = {directory / "lib": REPO / "lib"}
    for source in (REPO / "clutch").glob("*.clutch"):
        links[directory / "clutch" / source.name] = source
    # Over a `slug-arcade.clutch` an older checkout left build output in.
    links[directory / "clutch" / arcade.name] = arcade
    for entry in (directory / "clutch").iterdir():
        if entry.is_symlink() and entry not in links:
            entry.unlink(missing_ok=True)
    for link, source in links.items():
        if link.is_symlink() and os.readlink(link) == str(source):
            continue
        link.unlink(missing_ok=True)
        try:
            link.symlink_to(source, target_is_directory=True)
        except FileExistsError:
            pass
    return directory
