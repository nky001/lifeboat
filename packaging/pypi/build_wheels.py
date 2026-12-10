"""Builds the `lifeboat-cli` Python wheels from the release archives.

    python3 packaging/pypi/build_wheels.py dist

Each wheel holds the statically linked binary for one architecture, so `pip`,
`pipx` and `uvx` install Lifeboat with nothing downloaded or compiled at run time.
The `lifeboat` and `lifeboat-cli` commands replace their own process with the
binary, so standard input and output (used by `lifeboat mcp`) pass straight
through. Only the standard library is used.
"""

from __future__ import annotations

import base64
import csv
import hashlib
import io
import re
import sys
import tarfile
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
NAME = "lifeboat-cli"
MODULE = "lifeboat_cli"
SERVER_NAME = "io.github.nky001/lifeboat"
# The binaries are static, so any Linux with Python will do.
TAGS = {
    "x86_64-unknown-linux-musl": "manylinux_2_17_x86_64.manylinux2014_x86_64.musllinux_1_1_x86_64",
    "aarch64-unknown-linux-musl": "manylinux_2_17_aarch64.manylinux2014_aarch64.musllinux_1_1_aarch64",
}
# Zip entries need a date; this one keeps builds reproducible.
STAMP = (2026, 1, 1, 0, 0, 0)

LAUNCHER = '''"""Runs the Lifeboat binary that ships in this package."""

import os
import sys
from pathlib import Path

__version__ = "{version}"


def binary() -> str:
    return str(Path(__file__).resolve().parent / "bin" / "lifeboat")


def main() -> None:
    if not sys.platform.startswith("linux"):
        sys.stderr.write("lifeboat: only Linux is supported\\n")
        sys.exit(64)
    path = binary()
    os.execv(path, [path, *sys.argv[1:]])
'''

README = """# Lifeboat

<!-- mcp-name: {server} -->

Rehearse an upgrade of a Docker Compose application on an isolated copy of your
own data, see what the new version broke, and check whether you could roll back,
before you upgrade for real. Your live application is only read.

This package installs the `lifeboat` command (Linux, x86-64 or ARM64; needs
Docker Engine 28 or newer and the Compose plugin).

```sh
pipx install lifeboat-cli        # or: uv tool install lifeboat-cli
lifeboat doctor
lifeboat check --candidate app=example/app:2.0 --rollback
```

Use it from AI agents as a Model Context Protocol server:

```sh
uvx --from lifeboat-cli lifeboat mcp
```

- Documentation: https://lifeboat.niti.life
- Source: https://github.com/nky001/lifeboat
- Changelog: https://lifeboat.niti.life/changelog.html

Licensed under Apache-2.0.
"""


def record_hash(data: bytes) -> str:
    digest = base64.urlsafe_b64encode(hashlib.sha256(data).digest()).rstrip(b"=")
    return f"sha256={digest.decode()}"


def metadata(version: str) -> str:
    fields = [
        ("Metadata-Version", "2.1"),
        ("Name", NAME),
        ("Version", version),
        ("Summary", "Rehearse a Docker Compose upgrade on an isolated copy of your data "
                    "before you run it"),
        ("Home-page", "https://lifeboat.niti.life"),
        ("Author", "nky001"),
        ("License", "Apache-2.0"),
        ("Project-URL", "Documentation, https://lifeboat.niti.life"),
        ("Project-URL", "Source, https://github.com/nky001/lifeboat"),
        ("Project-URL", "Changelog, https://lifeboat.niti.life/changelog.html"),
        ("Keywords", "docker,docker-compose,upgrade,rollback,postgresql,mcp,devops"),
        ("Classifier", "Development Status :: 4 - Beta"),
        ("Classifier", "Environment :: Console"),
        ("Classifier", "Intended Audience :: System Administrators"),
        ("Classifier", "License :: OSI Approved :: Apache Software License"),
        ("Classifier", "Operating System :: POSIX :: Linux"),
        ("Classifier", "Programming Language :: Rust"),
        ("Classifier", "Topic :: System :: Systems Administration"),
        ("Requires-Python", ">=3.8"),
        ("Description-Content-Type", "text/markdown"),
    ]
    head = "".join(f"{key}: {value}\n" for key, value in fields)
    return head + "\n" + README.format(server=SERVER_NAME)


def build(archive: Path, target: str, version: str, out: Path) -> Path:
    with tarfile.open(archive) as tar:
        prefix = f"lifeboat-{version}-{target}"
        binary = tar.extractfile(f"{prefix}/lifeboat")
        license_file = tar.extractfile(f"{prefix}/LICENSE")
        if binary is None or license_file is None:
            raise SystemExit(f"{archive}: binary or LICENSE missing")
        binary_bytes, license_bytes = binary.read(), license_file.read()

    tag = TAGS[target]
    dist_info = f"{MODULE}-{version}.dist-info"
    files: list[tuple[str, bytes, int]] = [
        (f"{MODULE}/__init__.py", LAUNCHER.format(version=version).encode(), 0o644),
        (f"{MODULE}/__main__.py", b"from . import main\n\nmain()\n", 0o644),
        (f"{MODULE}/bin/lifeboat", binary_bytes, 0o755),
        (f"{dist_info}/METADATA", metadata(version).encode(), 0o644),
        (f"{dist_info}/WHEEL", "".join([
            "Wheel-Version: 1.0\n",
            "Generator: lifeboat build_wheels.py\n",
            "Root-Is-Purelib: false\n",
            *[f"Tag: py3-none-{t}\n" for t in tag.split(".")],
        ]).encode(), 0o644),
        (f"{dist_info}/entry_points.txt",
         f"[console_scripts]\nlifeboat = {MODULE}:main\nlifeboat-cli = {MODULE}:main\n".encode(),
         0o644),
        (f"{dist_info}/licenses/LICENSE", license_bytes, 0o644),
    ]
    record = io.StringIO()
    writer = csv.writer(record, lineterminator="\n")
    for path, data, _ in files:
        writer.writerow([path, record_hash(data), len(data)])
    writer.writerow([f"{dist_info}/RECORD", "", ""])
    files.append((f"{dist_info}/RECORD", record.getvalue().encode(), 0o644))

    wheel = out / f"{MODULE}-{version}-py3-none-{tag}.whl"
    with zipfile.ZipFile(wheel, "w", zipfile.ZIP_DEFLATED) as archive_out:
        for path, data, mode in files:
            info = zipfile.ZipInfo(path, STAMP)
            info.external_attr = (0o100000 | mode) << 16
            info.compress_type = zipfile.ZIP_DEFLATED
            archive_out.writestr(info, data)
    return wheel


def main() -> int:
    dist = Path(sys.argv[1] if len(sys.argv) > 1 else "dist")
    cargo = (ROOT / "Cargo.toml").read_text(encoding="utf-8")
    found = re.search(r'^version = "([^"]+)"', cargo, re.MULTILINE)
    if found is None:
        raise SystemExit("no version in Cargo.toml")
    version = found.group(1)
    out = dist / "pypi"
    out.mkdir(parents=True, exist_ok=True)
    for target in TAGS:
        archive = dist / f"lifeboat-{version}-{target}.tar.gz"
        if not archive.exists():
            raise SystemExit(f"missing {archive}")
        print(build(archive, target, version, out))
    return 0


if __name__ == "__main__":
    sys.exit(main())
