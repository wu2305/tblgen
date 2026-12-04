"""Compiler selection and reproducible identities for the Python author gates."""

import hashlib
from decimal import Decimal
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys


ROOT = Path(__file__).resolve().parents[1]


def decode_json(data):
    """Keep JSON decimal numbers exact and reject ambiguous/non-JSON input."""
    def invalid_constant(value):
        raise ValueError(f"non-finite JSON constant: {value}")

    def unique_keys(pairs):
        result = {}
        for key, value in pairs:
            if key in result:
                raise ValueError("duplicate JSON object key")
            result[key] = value
        return result

    return json.loads(data, parse_float=Decimal, parse_constant=invalid_constant,
                      object_pairs_hook=unique_keys)


def encode_json(value, level=0):
    """Write JSON numbers without sending Decimal through float or quoted text.

    Containers and Decimal need recursion; ordinary scalar encoding and string
    escaping remain the standard library encoder's responsibility.
    """
    if isinstance(value, Decimal):
        if not value.is_finite():
            raise ValueError("non-finite JSON decimal")
        token = str(value)
        # Decimal("2e0") prints as "2". Keep its decimal token kind on reread.
        return token + "e0" if token.lstrip("-").isdigit() else token
    if isinstance(value, dict):
        if not value:
            return "{}"
        parts = []
        for key, item in value.items():
            if not isinstance(key, str):
                raise ValueError("JSON object keys must be strings")
            parts.append("  " * (level + 1) + json.dumps(key, ensure_ascii=False, allow_nan=False)
                         + ": " + encode_json(item, level + 1))
        return "{\n" + ",\n".join(parts) + "\n" + "  " * level + "}"
    if isinstance(value, (list, tuple)):
        if not value:
            return "[]"
        return ("[\n" + ",\n".join("  " * (level + 1) + encode_json(item, level + 1) for item in value)
                + "\n" + "  " * level + "]")
    return json.dumps(value, ensure_ascii=False, allow_nan=False)


def resolve_binary(value):
    """Resolve an explicit executable; a bad TBLGEN must never fall back to cargo."""
    if not value or not str(value).strip():
        raise ValueError("TBLGEN must name an executable when set")
    candidate = Path(value).expanduser()
    if not candidate.is_file() and not os.path.dirname(str(value)):
        found = shutil.which(str(candidate))
        if found:
            candidate = Path(found)
    candidate = candidate.resolve(strict=True)
    if not candidate.is_file() or not os.access(candidate, os.X_OK):
        raise ValueError("TBLGEN must name an executable file")
    return str(candidate)


def compiler_command():
    binary = os.environ.get("TBLGEN")
    if binary is not None:
        return [resolve_binary(binary)]
    # Keep the developer fallback anchored to this checkout, even when a gate
    # is invoked from a different directory. Never silently select a PATH tblgen.
    return ["cargo", "run", "--quiet", "--locked", "--manifest-path",
            str(ROOT / "Cargo.toml"), "--"]


def file_identity(path):
    path = Path(path).resolve(strict=True)
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return {"path": str(path), "sha256": digest.hexdigest()}


def source_identity(paths):
    """Identify the running scripts without assuming they built the compiler."""
    files = [file_identity(path) for path in paths]
    parent = Path(paths[0]).resolve().parent
    try:
        head = subprocess.run(["git", "-C", str(parent), "rev-parse", "HEAD"],
                              capture_output=True, text=True)
    except FileNotFoundError:
        return {"git_commit": None, "git_tracked_dirty": None, "files": files}
    commit = head.stdout.strip() if head.returncode == 0 else None
    dirty = None
    if commit:
        tracked = subprocess.run(["git", "-C", str(parent), "ls-files", "--error-unmatch", "--",
                                  *[item["path"] for item in files]], capture_output=True, text=True)
        if tracked.returncode:
            # An unpacked bundle can sit inside an unrelated repository. Its
            # containing HEAD is not provenance for these untracked scripts.
            return {"git_commit": None, "git_tracked_dirty": None, "files": files}
        state = subprocess.run(["git", "-C", str(parent), "status", "--porcelain",
                                "--untracked-files=no"], capture_output=True, text=True)
        if state.returncode == 0:
            dirty = bool(state.stdout.strip())
    return {"git_commit": commit, "git_tracked_dirty": dirty, "files": files}


def report_compiler():
    command = compiler_command()
    identity = ({"selection": "TBLGEN", **file_identity(command[0])}
                if os.environ.get("TBLGEN") is not None
                else {"selection": "development cargo run", "command": command})
    print("Author gate compiler: " + json.dumps(identity), file=sys.stderr)
    return identity
