#!/usr/bin/env python3
"""Sync git-tracked file mtimes against a content-addressed Cargo cache manifest.

Prevents actions/checkout from resetting unchanged files to now() while ensuring
that modified, added, or reverted files in PRs (including stacked PRs whose commit
timestamps predate the cached build on main) receive mtimes strictly newer than
any cached artifact in target/.
"""

import argparse
import hashlib
import json
import os
import subprocess
import tempfile
import time
from typing import Dict, List, Tuple


CHUNK_SIZE = 65536


def load_manifest(path: str) -> Dict[str, List[object]]:
    """Load the saved {relpath: [sha256_hex, mtime_ns]} mapping if valid."""
    if not os.path.isfile(path):
        return {}
    try:
        with open(path, "r", encoding="utf-8") as handle:
            data = json.load(handle)
    except (OSError, ValueError):
        return {}
    if not isinstance(data, dict) or data.get("version") != 1:
        return {}
    files = data.get("files")
    if not isinstance(files, dict):
        return {}
    return files


def scan_max_artifact_sec(target_dir: str) -> int:
    """Scan shallow target/ deps and .fingerprint directories for max mtime_sec."""
    if not os.path.isdir(target_dir):
        return 0

    candidate_dirs: List[str] = []
    try:
        level1 = list(os.scandir(target_dir))
    except OSError:
        return 0

    for entry1 in level1:
        if not entry1.is_dir(follow_symlinks=False):
            continue
        for leaf in ("deps", ".fingerprint"):
            p = os.path.join(entry1.path, leaf)
            if os.path.isdir(p):
                candidate_dirs.append(p)
        try:
            level2 = list(os.scandir(entry1.path))
        except OSError:
            continue
        for entry2 in level2:
            if not entry2.is_dir(follow_symlinks=False):
                continue
            for leaf in ("deps", ".fingerprint"):
                p = os.path.join(entry2.path, leaf)
                if os.path.isdir(p):
                    candidate_dirs.append(p)

    max_sec = 0
    for directory in candidate_dirs:
        try:
            with os.scandir(directory) as it:
                for entry in it:
                    try:
                        st = entry.stat(follow_symlinks=False)
                    except OSError:
                        continue
                    sec = int(st.st_mtime_ns // 1_000_000_000)
                    if sec > max_sec:
                        max_sec = sec
        except OSError:
            continue

    return max_sec


def sha256_file(path: str) -> str:
    """Compute SHA-256 hex digest of a file using 64 KiB chunks."""
    hasher = hashlib.sha256()
    with open(path, "rb") as handle:
        while True:
            chunk = handle.read(CHUNK_SIZE)
            if not chunk:
                break
            hasher.update(chunk)
    return hasher.hexdigest()


def list_tracked_files() -> List[str]:
    """Enumerate git-tracked file paths relative to the working tree root."""
    raw = subprocess.check_output(["git", "ls-files", "-z"])
    return [p.decode("utf-8", errors="surrogateescape") for p in raw.split(b"\0") if p]


def write_manifest_atomic(path: str, files: Dict[str, List[object]]) -> None:
    """Atomically persist the manifest JSON via a temporary file in the same dir."""
    parent = os.path.dirname(os.path.abspath(path))
    if parent:
        os.makedirs(parent, exist_ok=True)
    payload = {"version": 1, "files": files}
    fd, tmp_path = tempfile.mkstemp(prefix=".manifest-", suffix=".tmp", dir=parent or ".")
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as handle:
            json.dump(payload, handle, separators=(",", ":"), sort_keys=True)
        os.replace(tmp_path, path)
    except Exception:
        try:
            os.unlink(tmp_path)
        except OSError:
            pass
        raise


def sync_mtimes(manifest_path: str, target_dir: str) -> Tuple[int, int, int]:
    """Sync tracked file mtimes against cached digests and artifact timestamps."""
    old_files = load_manifest(manifest_path)
    max_artifact_sec = scan_max_artifact_sec(target_dir)

    now_sec = int(time.time())
    if max_artifact_sec == 0:
        fresh_sec = now_sec - 2
    else:
        fresh_sec = max(now_sec, max_artifact_sec + 2)
    fresh_ns = fresh_sec * 1_000_000_000

    new_files: Dict[str, List[object]] = {}
    restored = 0
    touched = 0

    for relpath in list_tracked_files():
        if os.path.islink(relpath) or not os.path.isfile(relpath):
            continue
        digest = sha256_file(relpath)
        old_entry = old_files.get(relpath)
        if (
            isinstance(old_entry, list)
            and len(old_entry) == 2
            and old_entry[0] == digest
        ):
            saved_ns = int(old_entry[1])
            os.utime(relpath, ns=(saved_ns, saved_ns))
            new_files[relpath] = [digest, saved_ns]
            restored += 1
        else:
            os.utime(relpath, ns=(fresh_ns, fresh_ns))
            new_files[relpath] = [digest, fresh_ns]
            touched += 1

    write_manifest_atomic(manifest_path, new_files)
    return restored, touched, max_artifact_sec


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest", required=True, help="Path to JSON hash manifest")
    parser.add_argument("--target-dir", default="target", help="Cargo target directory")
    args = parser.parse_args()

    restored, touched, max_artifact_sec = sync_mtimes(args.manifest, args.target_dir)
    print(
        f"sync-cache-mtimes: restored {restored} unchanged, "
        f"touched {touched} changed/new (max_artifact_sec={max_artifact_sec})"
    )


if __name__ == "__main__":
    main()
