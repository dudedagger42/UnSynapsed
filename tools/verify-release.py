#!/usr/bin/env python3
"""Verify downloaded UnSynapsed releases offline using a trusted public key."""

import argparse
import hashlib
import json
from pathlib import Path
import re

try:
    from cryptography.exceptions import InvalidSignature
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PublicKey
except ImportError:
    raise SystemExit("Install the Python cryptography package before verifying a release.")

DEFAULT_KEY = Path(__file__).resolve().parents[1] / "release" / "public-key.hex"
MANIFEST = "UnSynapsed-release.json"
MAX_SIZE = 256 * 1024 * 1024
HEX32 = re.compile(r"[0-9a-fA-F]{64}")
VERSION = re.compile(r"(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}"
                     r"(?:\+[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*)?")


def read(path, limit):
    if path.is_symlink() or not path.is_file():
        raise ValueError(f"Expected a regular file at {path}")
    with path.open("rb") as stream:
        data = stream.read(limit + 1)
    if not 0 < len(data) <= limit:
        raise ValueError(f"Invalid file size for {path}")
    return data


def signed_bytes(path, key, limit):
    data = read(path, limit)
    signature = read(path.with_name(path.name + ".sig"), 64)
    try:
        key.verify(signature, data)
    except InvalidSignature:
        raise ValueError(f"Invalid Ed25519 signature for {path}") from None
    return data


def unique_fields(pairs):
    fields = dict(pairs)
    if len(fields) != len(pairs):
        raise ValueError("Duplicate JSON field in signed manifest")
    return fields


def verify(path, key, expected):
    raw = signed_bytes(path.with_name(MANIFEST), key, 16 * 1024)
    doc = json.loads(raw.decode("utf-8"), object_pairs_hook=unique_fields)
    if (not isinstance(doc, dict) or doc.keys() != {"schema", "product", "version", "assets"}
            or type(doc["schema"]) is not int or doc["schema"] != 1
            or doc["product"] != "UnSynapsed" or not isinstance(doc["assets"], list)):
        raise ValueError("Invalid UnSynapsed release manifest")
    version = doc["version"]
    if not isinstance(version, str) or len(version) > 80 or not VERSION.fullmatch(version):
        raise ValueError("Invalid release version")
    if expected is not None and version != expected:
        raise ValueError(f"Expected version {expected}, received {version}")

    seen = {MANIFEST.lower()}
    selected = None
    for item in doc["assets"]:
        if not isinstance(item, dict) or item.keys() != {"name", "size", "sha256"}:
            raise ValueError("Invalid asset entry")
        name, size, digest = item["name"], item["size"], item["sha256"]
        if (not isinstance(name, str) or not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_.-]*", name)
                or name.lower() in seen or name.lower().endswith((".", ".sig"))
                or type(size) is not int or not 1 <= size <= MAX_SIZE
                or not isinstance(digest, str) or not HEX32.fullmatch(digest)):
            raise ValueError("Invalid or duplicate asset in signed manifest")
        seen.add(name.lower())
        if name == path.name:
            selected = item
    if selected is None:
        raise ValueError(f"Missing original filename {path.name} in signed manifest")
    data = signed_bytes(path, key, selected["size"])
    if len(data) != selected["size"] or hashlib.sha256(data).hexdigest() != selected["sha256"].lower():
        raise ValueError(f"Size or SHA-256 mismatch for {path}")
    print(f"Verified UnSynapsed {version}  {path}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--key", type=Path, default=DEFAULT_KEY, help="Trusted Ed25519 public key in hex")
    parser.add_argument("--version", help="Expected stable version, e.g. 0.2.0")
    parser.add_argument("artifacts", type=Path, nargs="+", help="Original files with adjacent signatures and manifest")
    args = parser.parse_args()
    try:
        text = read(args.key, 66).decode("ascii").rstrip("\r\n")
        if not HEX32.fullmatch(text):
            raise ValueError("Expected a 64-character hexadecimal public key")
        raw = bytes.fromhex(text)
        if len(set(raw)) == 1 or not any(raw[1:]):
            raise ValueError("Invalid public key")
        key = Ed25519PublicKey.from_public_bytes(raw)
        for path in args.artifacts:
            verify(path, key, args.version)
    except (OSError, ValueError, RecursionError) as error:
        parser.exit(1, f"Verification failed. {error}\n")


if __name__ == "__main__":
    main()
