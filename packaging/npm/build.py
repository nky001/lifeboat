"""Assembles the `lifeboat-cli` npm package from the release archives.

    python3 packaging/npm/build.py dist      # then: npm pack dist/npm/lifeboat-cli

The package holds the static binaries for x86-64 and ARM64 and a small launcher.
It has no install scripts and downloads nothing. Only the standard library is used.
"""

from __future__ import annotations

import json
import re
import shutil
import sys
import tarfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
HERE = Path(__file__).resolve().parent
TARGETS = {"x86_64-unknown-linux-musl": "x64", "aarch64-unknown-linux-musl": "arm64"}

README = """# lifeboat-cli

Rehearse an upgrade of a Docker Compose application on an isolated copy of your
own data, see what the new version broke, and check whether you could roll back,
before you upgrade for real. Your live application is only read.

This package installs the `lifeboat` command (Linux, x86-64 or ARM64; needs
Docker Engine 28 or newer and the Compose plugin).

```sh
npx -y lifeboat-cli doctor
npx -y lifeboat-cli check --candidate app=example/app:2.0 --rollback
```

## As an MCP server for AI agents

In your MCP client's configuration, add a server with the command `npx` and the
arguments `["-y", "lifeboat-cli", "mcp"]`. Starting a rehearsal, the one step that
reads production, needs explicit confirmation.

- Documentation: https://lifeboat.niti.life
- Source: https://github.com/nky001/lifeboat
- Changelog: https://lifeboat.niti.life/changelog.html

Licensed under Apache-2.0.
"""


def main() -> int:
    dist = Path(sys.argv[1] if len(sys.argv) > 1 else "dist")
    cargo = (ROOT / "Cargo.toml").read_text(encoding="utf-8")
    found = re.search(r'^version = "([^"]+)"', cargo, re.MULTILINE)
    if found is None:
        raise SystemExit("no version in Cargo.toml")
    version = found.group(1)

    out = dist / "npm" / "lifeboat-cli"
    if out.exists():
        shutil.rmtree(out)
    (out / "bin").mkdir(parents=True)
    shutil.copyfile(HERE / "lifeboat.js", out / "bin" / "lifeboat.js")
    (out / "bin" / "lifeboat.js").chmod(0o755)
    for target, arch in TARGETS.items():
        archive = dist / f"lifeboat-{version}-{target}.tar.gz"
        if not archive.exists():
            raise SystemExit(f"missing {archive}")
        with tarfile.open(archive) as tar:
            member = tar.extractfile(f"lifeboat-{version}-{target}/lifeboat")
            if member is None:
                raise SystemExit(f"{archive}: no binary")
            binary = out / "native" / arch / "lifeboat"
            binary.parent.mkdir(parents=True)
            binary.write_bytes(member.read())
            binary.chmod(0o755)
    shutil.copyfile(ROOT / "LICENSE", out / "LICENSE")
    (out / "README.md").write_text(README, encoding="utf-8")
    package = {
        "name": "lifeboat-cli",
        "version": version,
        "description": "Rehearse a Docker Compose upgrade on an isolated copy of your data, "
                       "see what broke, and check if you can roll back. Includes an MCP server.",
        "mcpName": "io.github.nky001/lifeboat",
        "license": "Apache-2.0",
        "author": "nky001",
        "homepage": "https://lifeboat.niti.life",
        "repository": {"type": "git", "url": "git+https://github.com/nky001/lifeboat.git"},
        "bugs": {"url": "https://github.com/nky001/lifeboat/issues"},
        "keywords": ["docker", "docker-compose", "upgrade", "rollback", "postgresql",
                     "mcp", "mcp-server", "devops", "cli"],
        "bin": {"lifeboat": "bin/lifeboat.js", "lifeboat-cli": "bin/lifeboat.js"},
        "files": ["bin", "native", "LICENSE", "README.md"],
        "os": ["linux"],
        "cpu": ["x64", "arm64"],
        "engines": {"node": ">=18"},
    }
    (out / "package.json").write_text(json.dumps(package, indent=2) + "\n", encoding="utf-8")
    print(out)
    return 0


if __name__ == "__main__":
    sys.exit(main())
