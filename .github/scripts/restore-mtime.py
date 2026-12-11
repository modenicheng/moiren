#!/usr/bin/env python3
"""Restore git-tracked file mtimes to their latest committer timestamp (%ct).

Prevents actions/checkout from resetting every tracked file's mtime to now and
forcing Cargo to recompile unchanged path dependencies (notably vendor/gpui-pre)
and unchanged workspace crates after rust-cache restores target/.
"""
import os
import subprocess


def main() -> None:
    tracked = {
        p.decode("utf-8", errors="surrogateescape")
        for p in subprocess.check_output(["git", "ls-files", "-z"]).split(b"\0")
        if p
    }
    remaining = set(tracked)
    proc = subprocess.Popen(
        [
            "git",
            "-c",
            "core.quotepath=false",
            "log",
            "--no-renames",
            "--pretty=format:COMMIT %ct",
            "--name-only",
        ],
        stdout=subprocess.PIPE,
        text=True,
        encoding="utf-8",
        errors="surrogateescape",
    )
    assert proc.stdout is not None
    ts = None
    updated = 0
    for raw in proc.stdout:
        line = raw.rstrip("\r\n")
        if not line:
            continue
        if line.startswith("COMMIT "):
            ts = int(line[7:])
            continue
        if ts is not None and line in remaining:
            remaining.remove(line)
            if os.path.exists(line):
                os.utime(line, (ts, ts))
                updated += 1
            if not remaining:
                proc.terminate()
                break
    proc.wait()
    print(f"restore-mtime: updated {updated} tracked files ({len(remaining)} skipped)")


if __name__ == "__main__":
    main()
