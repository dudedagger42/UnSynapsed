#!/usr/bin/env python3
"""Sign reviewed binaries and archives locally. No network or publishing."""
import argparse
import getpass
import hashlib
import json
from pathlib import Path
import re
import tomllib

from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey

ROOT = Path(__file__).resolve().parents[1]
MANIFEST = "UnSynapsed-release.json"
MAX_SIZE = 256 * 1024 * 1024
ASSET = re.compile(r"UnSynapsed-(?:Windows-(?:arm64|x64)\.(?:exe|zip)|(?:macOS|Linux)-(?:arm64|x64)(?:\.tar\.gz)?)")


def load_key(path):
    if path.resolve().is_relative_to(ROOT):
        raise ValueError("Keep the private key outside the checkout")
    if path.suffix == ".dpapi":
        import win32crypt
        raw = win32crypt.CryptUnprotectData(path.read_bytes(), None, None, None, 1)[1]
        key = Ed25519PrivateKey.from_private_bytes(raw)
    else:
        password = getpass.getpass("Private key passphrase: ").encode()
        key = serialization.load_pem_private_key(path.read_bytes(), password=password)
    expected = bytes.fromhex((ROOT / "release/public-key.hex").read_text("ascii"))
    if not isinstance(key, Ed25519PrivateKey) or key.public_key().public_bytes_raw() != expected:
        raise ValueError("Wrong signing key for this checkout")
    return key


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--key", required=True, type=Path, help="Encrypted PKCS#8 PEM or Windows .dpapi key")
    parser.add_argument("directory", type=Path, help="Clean staging directory containing only release assets")
    args = parser.parse_args()
    version = tomllib.loads((ROOT / "Cargo.toml").read_text("utf-8"))["package"]["version"]
    if not re.fullmatch(r"(?:0|[1-9]\d*)(?:\.(?:0|[1-9]\d*)){2}", version):
        parser.error("Expected a stable version")
    folder = args.directory.resolve()
    assets = sorted(folder.iterdir())
    if not assets or folder.is_relative_to(ROOT):
        parser.error("Use an external folder with reviewed release binaries and archives")
    for file in assets:
        if (file.is_symlink() or not file.is_file() or not ASSET.fullmatch(file.name)
                or not 0 < file.stat().st_size <= MAX_SIZE):
            parser.error(f"Unexpected file or size for {file.name}")
    key = load_key(args.key)
    manifest = {"schema": 1, "product": "UnSynapsed", "version": version, "assets": []}
    outputs = {}
    for file in assets:
        with file.open("rb") as stream:
            data = stream.read(MAX_SIZE + 1)
        if not 0 < len(data) <= MAX_SIZE:
            parser.error(f"Unexpected size for {file.name}")
        manifest["assets"].append({"name": file.name, "size": len(data),
                                   "sha256": hashlib.sha256(data).hexdigest()})
        outputs[file.name + ".sig"] = key.sign(data)
        del data
    raw = (json.dumps(manifest, indent=2) + "\n").encode("utf-8")
    outputs[MANIFEST] = raw
    outputs[MANIFEST + ".sig"] = key.sign(raw)
    for name, content in outputs.items():
        with (folder / name).open("xb") as output:
            output.write(content)
    print(f"Signed {len(assets)} files and the UnSynapsed {version} manifest.")


if __name__ == "__main__":
    main()
