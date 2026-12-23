"""Install verified viewing copies without replacing an earlier export."""

import os
import shutil
import tempfile
from pathlib import Path
from .editor import read, digest


def deliver(folder, directory=None):
    request = read(folder / "request.json")
    job = read(folder / "verified.json")
    if (
        request.get("auto") is not True
        or request["snapshot"] != digest(job)
        or read(folder / "rippflow.json").get("status") != "completed"
    ):
        raise ValueError("Unverified export")
    directory = directory or Path.home() / "Videos/Rippflow/Edited"
    directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    for source in job["sources"]:
        path = folder / (source["id"] + "-edited.mp4")
        stem = Path(source["path"]).stem + "-edited"
        with tempfile.NamedTemporaryFile(dir=directory, prefix=".export-") as tmp:
            with path.open("rb") as src:
                shutil.copyfileobj(src, tmp, 1024 * 1024)
            tmp.flush()
            os.fsync(tmp.fileno())
            number = 1
            while True:
                suffix = "" if number == 1 else f"-{number}"
                dest = directory / (stem + suffix + ".mp4")
                extensions = (
                    ".chapters.txt",
                    ".title.txt",
                    ".description.txt",
                    ".thumbnail.jpg",
                )
                if any(dest.with_suffix(ext).exists() for ext in extensions):
                    number += 1
                    continue
                try:
                    os.link(tmp.name, dest)
                    break
                except FileExistsError:
                    number += 1
        for ext in extensions:
            draft = folder / (source["id"] + ext)
            if draft.is_file():
                with tempfile.NamedTemporaryFile(
                    dir=directory, prefix=".youtube-"
                ) as tmp:
                    tmp.write(draft.read_bytes())
                    tmp.flush()
                    os.fsync(tmp.fileno())
                    os.link(tmp.name, dest.with_suffix(ext))
        yield dest
