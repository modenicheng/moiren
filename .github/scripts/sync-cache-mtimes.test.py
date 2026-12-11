#!/usr/bin/env python3
"""Unit tests for sync-cache-mtimes.py."""

import importlib.util
import json
import os
import subprocess
import tempfile
import time
import unittest


HERE = os.path.dirname(os.path.abspath(__file__))
SCRIPT_PATH = os.path.join(HERE, "sync-cache-mtimes.py")

spec = importlib.util.spec_from_file_location("sync_cache_mtimes", SCRIPT_PATH)
assert spec is not None and spec.loader is not None
sync_mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(sync_mod)


class SyncCacheMtimesTests(unittest.TestCase):
    def setUp(self) -> None:
        self._orig_cwd = os.getcwd()
        self._tmp = tempfile.TemporaryDirectory()
        self.repo = self._tmp.name
        os.chdir(self.repo)
        subprocess.check_call(["git", "init", "-q"], cwd=self.repo)
        subprocess.check_call(["git", "config", "user.email", "test@example.com"], cwd=self.repo)
        subprocess.check_call(["git", "config", "user.name", "Test"], cwd=self.repo)

        self.manifest = os.path.join(self.repo, "cache", "file-hashes.json")
        self.target = os.path.join(self.repo, "target")

        self._write_and_track("a.rs", "fn a() -> i32 { 1 }\n")
        self._write_and_track("b.rs", "fn b() -> i32 { 2 }\n")
        subprocess.check_call(["git", "commit", "-q", "-m", "init"], cwd=self.repo)

    def tearDown(self) -> None:
        os.chdir(self._orig_cwd)
        self._tmp.cleanup()

    def _write_and_track(self, relpath: str, content: str) -> str:
        full = os.path.join(self.repo, relpath)
        os.makedirs(os.path.dirname(full) or self.repo, exist_ok=True)
        with open(full, "w", encoding="utf-8", newline="\n") as handle:
            handle.write(content)
        subprocess.check_call(["git", "add", relpath], cwd=self.repo)
        return full

    def _create_artifact(self, relpath: str, sec: int) -> str:
        full = os.path.join(self.target, relpath)
        os.makedirs(os.path.dirname(full), exist_ok=True)
        with open(full, "wb") as handle:
            handle.write(b"rlib")
        ns = sec * 1_000_000_000
        os.utime(full, ns=(ns, ns))
        return full

    def test_cold_cache_writes_whole_second_manifest_not_in_future(self) -> None:
        before = int(time.time())
        restored, touched, max_sec = sync_mod.sync_mtimes(self.manifest, self.target)
        after = int(time.time())

        self.assertEqual(max_sec, 0)
        self.assertEqual(restored, 0)
        self.assertEqual(touched, 2)
        self.assertTrue(os.path.isfile(self.manifest))

        with open(self.manifest, "r", encoding="utf-8") as handle:
            data = json.load(handle)
        self.assertEqual(data["version"], 1)
        for rel in ("a.rs", "b.rs"):
            mtime_ns = data["files"][rel][1]
            self.assertEqual(mtime_ns % 1_000_000_000, 0)
            self.assertLessEqual(mtime_ns // 1_000_000_000, after)
            self.assertGreaterEqual(mtime_ns // 1_000_000_000, before - 2)
            self.assertEqual(os.stat(rel).st_mtime_ns, mtime_ns)

    def test_warm_cache_unchanged_restores_saved_mtimes(self) -> None:
        sync_mod.sync_mtimes(self.manifest, self.target)
        saved_a = os.stat("a.rs").st_mtime_ns
        saved_b = os.stat("b.rs").st_mtime_ns

        # Simulate actions/checkout resetting mtimes to a different timestamp.
        checkout_ns = (int(time.time()) + 50) * 1_000_000_000
        os.utime("a.rs", ns=(checkout_ns, checkout_ns))
        os.utime("b.rs", ns=(checkout_ns, checkout_ns))

        artifact_sec = int(time.time()) + 10
        self._create_artifact("debug/deps/libmoiren_core.rlib", artifact_sec)

        restored, touched, max_sec = sync_mod.sync_mtimes(self.manifest, self.target)
        self.assertEqual(max_sec, artifact_sec)
        self.assertEqual(restored, 2)
        self.assertEqual(touched, 0)
        self.assertEqual(os.stat("a.rs").st_mtime_ns, saved_a)
        self.assertEqual(os.stat("b.rs").st_mtime_ns, saved_b)

    def test_warm_cache_backdated_modified_file_is_newer_than_artifact(self) -> None:
        sync_mod.sync_mtimes(self.manifest, self.target)
        saved_b = os.stat("b.rs").st_mtime_ns

        artifact_sec = int(time.time()) + 120
        rlib = self._create_artifact("debug/deps/libmoiren_core.rlib", artifact_sec)

        # Modify a.rs and backdate its mtime well before the cached .rlib (stacked PR case).
        self._write_and_track("a.rs", "fn a() -> i32 { 42 }\n")
        backdated_ns = (artifact_sec - 3600) * 1_000_000_000
        os.utime("a.rs", ns=(backdated_ns, backdated_ns))

        restored, touched, max_sec = sync_mod.sync_mtimes(self.manifest, self.target)
        self.assertEqual(max_sec, artifact_sec)
        self.assertEqual(restored, 1)
        self.assertEqual(touched, 1)
        self.assertGreater(os.stat("a.rs").st_mtime_ns, os.stat(rlib).st_mtime_ns)
        self.assertEqual(os.stat("b.rs").st_mtime_ns, saved_b)

    def test_warm_cache_reverted_file_touches_newer_than_artifact(self) -> None:
        # Cached state has newer content in a.rs than the old commit being built.
        self._write_and_track("a.rs", "fn a() -> i32 { 99 }\n")
        sync_mod.sync_mtimes(self.manifest, self.target)

        artifact_sec = int(time.time()) + 60
        rlib = self._create_artifact("debug/deps/libmoiren_core.rlib", artifact_sec)

        # Revert a.rs back to original content and backdate it.
        self._write_and_track("a.rs", "fn a() -> i32 { 1 }\n")
        old_ns = (artifact_sec - 500) * 1_000_000_000
        os.utime("a.rs", ns=(old_ns, old_ns))

        restored, touched, _ = sync_mod.sync_mtimes(self.manifest, self.target)
        self.assertEqual(restored, 1)
        self.assertEqual(touched, 1)
        self.assertGreater(os.stat("a.rs").st_mtime_ns, os.stat(rlib).st_mtime_ns)

    def test_missing_manifest_with_preexisting_artifact_touches_all_newer(self) -> None:
        artifact_sec = int(time.time()) + 90
        rlib = self._create_artifact("debug/deps/libmoiren_core.rlib", artifact_sec)
        old_ns = (artifact_sec - 1000) * 1_000_000_000
        os.utime("a.rs", ns=(old_ns, old_ns))
        os.utime("b.rs", ns=(old_ns, old_ns))

        restored, touched, max_sec = sync_mod.sync_mtimes(self.manifest, self.target)
        self.assertEqual(max_sec, artifact_sec)
        self.assertEqual(restored, 0)
        self.assertEqual(touched, 2)
        self.assertGreater(os.stat("a.rs").st_mtime_ns, os.stat(rlib).st_mtime_ns)
        self.assertGreater(os.stat("b.rs").st_mtime_ns, os.stat(rlib).st_mtime_ns)

    def test_release_cross_target_layout_is_scanned(self) -> None:
        sync_mod.sync_mtimes(self.manifest, self.target)
        artifact_sec = int(time.time()) + 300
        rlib = self._create_artifact(
            "x86_64-pc-windows-msvc/release/deps/app.rlib", artifact_sec
        )
        self._write_and_track("a.rs", "fn a() -> i32 { 7 }\n")

        restored, touched, max_sec = sync_mod.sync_mtimes(self.manifest, self.target)
        self.assertEqual(max_sec, artifact_sec)
        self.assertEqual(restored, 1)
        self.assertEqual(touched, 1)
        self.assertGreater(os.stat("a.rs").st_mtime_ns, os.stat(rlib).st_mtime_ns)


if __name__ == "__main__":
    unittest.main(verbosity=2)
