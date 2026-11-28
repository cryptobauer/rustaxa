"""Test the Rust source size check against temporary Git repositories."""

import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parent.parent
CHECK = ROOT / "scripts/check-staged-file-size"
LIMIT = 20_000


class CheckStagedFileSizeTests(unittest.TestCase):
    def setUp(self):
        fixture = tempfile.TemporaryDirectory()
        self.addCleanup(fixture.cleanup)
        self.repo = Path(fixture.name)
        self.git("init", "--quiet")
        self.git("config", "user.name", "Size check test")
        self.git("config", "user.email", "test@example.invalid")
        self.git("config", "core.hooksPath", str(self.repo / ".githooks"))

    def git(self, *args):
        return subprocess.run(
            ["git", *args], cwd=self.repo, capture_output=True, check=True
        ).stdout.decode().strip()

    def write(self, path, data):
        target = self.repo / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(data)

    def stage(self, path, size):
        self.write(path, b"x" * size)
        self.git("add", "--", path)

    def commit(self):
        self.git("commit", "--quiet", "--allow-empty", "-m", "Test fixture")
        return self.git("rev-parse", "HEAD")

    def check(self, *args, status=0):
        result = subprocess.run([CHECK, *args], cwd=self.repo, capture_output=True, text=True)
        self.assertEqual(result.returncode, status, result.stderr)
        return result.stderr

    def test_boundary_and_all_failures(self):
        self.stage("rust/src/limit.rs", LIMIT)
        self.check()
        self.stage("rust/tests/over limit.cpp", LIMIT + 1)
        self.stage("rust/tests/with\na newline.hpp", LIMIT + 2)
        errors = self.check(status=1)
        self.assertIn("'rust/tests/over limit.cpp' has 20,001 staged bytes", errors)
        self.assertIn("'rust/tests/with\\na newline.hpp' has 20,002 staged bytes", errors)
        self.assertNotIn("rust/src/limit.rs", errors)

    def test_checks_staged_content(self):
        path = "rust/tests/partial.rs"
        self.stage(path, LIMIT)
        self.write(path, b"x" * (LIMIT + 1))
        self.check()
        self.git("add", "--", path)
        self.write(path, b"x")
        self.assertIn("20,001 staged bytes", self.check(status=1))

    def test_rename_across_scope_and_delete(self):
        self.stage("rust/inside.rs", LIMIT + 1)
        self.stage("outside.rs", LIMIT + 1)
        self.stage("rust/remove.rs", LIMIT + 1)
        self.commit()
        self.git("mv", "rust/inside.rs", "move out.rs")
        self.git("rm", "--quiet", "rust/remove.rs")
        self.check()
        (self.repo / "rust").mkdir(exist_ok=True)
        self.git("mv", "outside.rs", "rust/move in.rs")
        self.assertIn("rust/move in.rs", self.check(status=1))

    def test_copy_destination(self):
        self.stage("rust/original.rs", LIMIT + 1)
        self.commit()
        self.stage("rust/copied.rs", LIMIT + 1)
        errors = self.check(status=1)
        self.assertIn("rust/copied.rs", errors)
        self.assertNotIn("rust/original.rs", errors)

    def test_gitlink_and_type_change(self):
        self.stage("rust/existing.rs", 1)
        revision = self.commit()
        cached_link = f"160000,{revision},rust/submodule.rs"
        self.git("update-index", "--add", "--cacheinfo", cached_link)
        self.check()
        (self.repo / "rust/submodule.rs").mkdir()
        self.commit()
        self.git("update-index", "--force-remove", "rust/submodule.rs")
        (self.repo / "rust/submodule.rs").rmdir()
        self.stage("rust/submodule.rs", LIMIT + 1)
        self.assertIn("rust/submodule.rs", self.check(status=1))

    def test_staged_attributes_require_literal_tracked_path(self):
        self.stage("rust/generated output.rs", LIMIT + 1)
        self.write(".gitattributes", b'"/rust/generated output.rs" -token-limit\n')
        self.check(status=1)
        self.git("add", "--", ".gitattributes")
        self.write(".gitattributes", b"")
        self.check()
        self.write(".gitattributes", b"rust/*.rs -token-limit\n")
        self.git("add", "--", ".gitattributes")
        self.check(status=1)
        self.write(".git/info/attributes", b'"rust/generated output.rs" -token-limit\n')
        self.check(status=1)

    def test_nested_attributes_and_commit_snapshot(self):
        base = self.commit()
        self.stage("rust/src/generated.rs", LIMIT + 1)
        self.write("rust/src/.gitattributes", b"/generated.rs -token-limit\n")
        self.git("add", "--", "rust/src/.gitattributes")
        self.check()
        head = self.commit()
        self.git("rm", "--quiet", "rust/src/.gitattributes")
        self.check("--all", status=1)
        self.check("--range", base, head)

    def test_audit_and_clean_commit_range(self):
        self.stage("rust/old.rs", LIMIT + 1)
        base = self.commit()
        self.stage("rust/test-data/large.json", LIMIT + 1)
        self.stage("rust/Cargo.lock", LIMIT + 1)
        self.stage("outside.cpp", LIMIT + 1)
        self.check()
        head = self.commit()
        self.check("--range", base, head)
        self.assertIn("rust/old.rs", self.check("--all", status=1))
        self.stage("rust/new.rs", LIMIT + 2)
        head = self.commit()
        self.check()
        errors = self.check("--range", base, head, status=1)
        self.assertIn("'rust/new.rs' has 20,002 committed bytes", errors)
        self.assertNotIn("rust/old.rs", errors)

    def test_pre_commit_stops_before_cargo(self):
        for path in ("Makefile", ".githooks/pre-commit", "scripts/check-staged-file-size"):
            target = self.repo / path
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(ROOT / path, target)
        self.stage("rust/too-large.rs", LIMIT + 1)
        self.write("bin/cargo", b"#!/bin/sh\ntouch cargo-called\nexit 1\n")
        (self.repo / "bin/cargo").chmod(0o755)
        environment = dict(os.environ, PATH=str(self.repo / "bin") + os.pathsep + os.environ["PATH"])
        result = subprocess.run(
            ["git", "commit", "-m", "Reject oversized source"], cwd=self.repo,
            capture_output=True, text=True, env=environment,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("'rust/too-large.rs' has 20,001 staged bytes", result.stderr)
        self.assertFalse((self.repo / "cargo-called").exists())


if __name__ == "__main__":
    unittest.main()
