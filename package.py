"""Build an offline member Skill for this host, or package a supplied target binary."""

import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import platform
import re
import subprocess
import tomllib
from tempfile import TemporaryDirectory
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo


SOURCE = Path(__file__).resolve().parent


def host_platform():
    system = {"Darwin": "macos"}.get(platform.system(), platform.system().lower())
    machine = platform.machine().lower()
    arch = {"aarch64": "arm64", "amd64": "x86_64", "i686": "x86"}.get(machine, machine)
    return f"{system}-{arch}"


def build_member():
    result = subprocess.run([
        "cargo", "build", "--release", "--locked", "--bin", "xuezi-member",
        "--manifest-path", str(SOURCE / "Cargo.toml"), "--message-format=json-render-diagnostics",
    ], stdout=subprocess.PIPE, text=True, check=True)
    for line in result.stdout.splitlines():
        message = json.loads(line)
        if message.get("executable") and message["target"]["name"] == "xuezi-member":
            return Path(message["executable"])
    raise RuntimeError("Cargo did not report an xuezi-member executable")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=os.environ.get("XUEZI_MEMBER_BINARY"),
                        help="use an existing executable (default: build the native Rust client)")
    parser.add_argument("--platform", default=host_platform(),
                        help="binary's platform, e.g. macos-arm64, linux-arm64 or windows-x86_64")
    parser.add_argument("--output-dir", type=Path, default=SOURCE / "dist")
    args = parser.parse_args()
    if not re.fullmatch(r"[a-z0-9]+-[a-z0-9_]+", args.platform):
        parser.error("--platform must be an OS-architecture pair")
    if args.binary is None and args.platform != host_platform():
        parser.error("provide --binary for a different target platform")

    binary = args.binary or build_member()
    executable = "bin/xuezi-member.exe" if args.platform.startswith("windows-") else "bin/xuezi-member"
    files = {name: (SOURCE / name).read_bytes() for name in ("SKILL.md", "LICENSE")}
    files[executable] = binary.read_bytes()
    hashes = {name: sha256(data).hexdigest() for name, data in files.items()}
    version = sha256(json.dumps(hashes, sort_keys=True).encode()).hexdigest()
    release = tomllib.loads((SOURCE / "Cargo.toml").read_text(encoding="utf-8"))["package"]["version"]
    manifest = {"name": "xuezi-member", "version": version, "release": "v" + release, "platform": args.platform,
                "entrypoint": "SKILL.md", "executable": executable, "files": hashes}
    files["manifest.json"] = (json.dumps(manifest, indent=2) + "\n").encode()
    args.output_dir.mkdir(parents=True, exist_ok=True)
    archive = args.output_dir / f"xuezi-member-{args.platform}.zip"
    with TemporaryDirectory(dir=args.output_dir) as staging:
        package = Path(staging) / archive.name
        with ZipFile(package, "w") as output:
            for name, data in files.items():
                entry = ZipInfo("xuezi-member/" + name)
                entry.create_system = 3
                entry.external_attr = (0o100755 if name == executable else 0o100644) << 16
                output.writestr(entry, data, compress_type=ZIP_DEFLATED)
        package.replace(archive)
    print(f"{sha256(archive.read_bytes()).hexdigest()}  {archive}")


if __name__ == "__main__":
    main()
