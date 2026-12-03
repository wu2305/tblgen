"""Compiler selection and reproducible identities for the Python author gates."""

import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys


ROOT = Path(__file__).resolve().parents[1]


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
