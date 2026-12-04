"""Test the Rust source size check against temporary Git repositories."""

import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CHECK = ROOT / ".githooks/check-staged-file-size"
LIMIT = 20_000


class CheckStagedFileSizeTests(unittest.TestCase):
    def setUp(self) -> None:
        fixture = tempfile.TemporaryDirectory()
        self.addCleanup(fixture.cleanup)
        self.repo = Path(fixture.name)
        self.git("init", "--quiet")
        self.git("config", "user.name", "Size check test")
        self.git("config", "user.email", "test@example.invalid")
        self.git("config", "core.hooksPath", str(self.repo / ".githooks"))

    def git(self, *args: str) -> str:
        return (
            subprocess.run(
                ["git", *args], cwd=self.repo, capture_output=True, check=True
            )
            .stdout.decode()
            .strip()
        )

    def write(self, path: str, data: bytes) -> None:
        target = self.repo / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(data)

    def stage(self, path: str, size: int) -> None:
        self.write(path, b"x" * size)
        self.git("add", "--", path)

    def commit(self) -> str:
        self.git("commit", "--quiet", "--allow-empty", "-m", "Test fixture")
        return self.git("rev-parse", "HEAD")

    def check(self, *args: str, status: int = 0) -> str:
        result = subprocess.run(
            [CHECK, *args], cwd=self.repo, capture_output=True, text=True
        )
        self.assertEqual(result.returncode, status, result.stderr)
        return result.stderr

    def test_boundary_and_all_failures(self) -> None:
        self.stage("crates/src/limit.rs", LIMIT)
        self.check()
        self.stage("crates/tests/over limit.rs", LIMIT + 1)
        self.stage("crates/tests/with\na newline.rs", LIMIT + 2)
        errors = self.check(status=1)
        self.assertIn("'crates/tests/over limit.rs' has 20,001 staged bytes", errors)
        self.assertIn(
            "'crates/tests/with\\na newline.rs' has 20,002 staged bytes", errors
        )
        self.assertNotIn("crates/src/limit.rs", errors)

    def test_checks_staged_content(self) -> None:
        path = "crates/tests/partial.rs"
        self.stage(path, LIMIT)
        self.write(path, b"x" * (LIMIT + 1))
        self.check()
        self.git("add", "--", path)
        self.write(path, b"x")
        self.assertIn("20,001 staged bytes", self.check(status=1))

    def test_rename_across_scope_and_delete(self) -> None:
        self.stage("crates/inside.rs", LIMIT + 1)
        self.stage("outside.rs", LIMIT + 1)
        self.stage("crates/remove.rs", LIMIT + 1)
        self.commit()
        self.git("mv", "crates/inside.rs", "move out.rs")
        self.git("rm", "--quiet", "crates/remove.rs")
        self.check()
        (self.repo / "crates").mkdir(exist_ok=True)
        self.git("mv", "outside.rs", "crates/move in.rs")
        self.assertIn("crates/move in.rs", self.check(status=1))

    def test_copy_destination(self) -> None:
        self.stage("crates/original.rs", LIMIT + 1)
        self.commit()
        self.stage("crates/copied.rs", LIMIT + 1)
        errors = self.check(status=1)
        self.assertIn("crates/copied.rs", errors)
        self.assertNotIn("crates/original.rs", errors)

    def test_gitlink_and_type_change(self) -> None:
        self.stage("crates/existing.rs", 1)
        revision = self.commit()
        cached_link = f"160000,{revision},crates/submodule.rs"
        self.git("update-index", "--add", "--cacheinfo", cached_link)
        self.check()
        (self.repo / "crates/submodule.rs").mkdir()
        self.commit()
        self.git("update-index", "--force-remove", "crates/submodule.rs")
        (self.repo / "crates/submodule.rs").rmdir()
        self.stage("crates/submodule.rs", LIMIT + 1)
        self.assertIn("crates/submodule.rs", self.check(status=1))

    def test_staged_attributes_require_literal_tracked_path(self) -> None:
        self.stage("crates/generated output.rs", LIMIT + 1)
        self.write(".gitattributes", b'"/crates/generated output.rs" -token-limit\n')
        self.check(status=1)
        self.git("add", "--", ".gitattributes")
        self.write(".gitattributes", b"")
        self.check()
        self.write(".gitattributes", b"crates/*.rs -token-limit\n")
        self.git("add", "--", ".gitattributes")
        self.check(status=1)
        self.write(
            ".git/info/attributes", b'"crates/generated output.rs" -token-limit\n'
        )
        self.check(status=1)

    def test_nested_attributes_and_commit_snapshot(self) -> None:
        base = self.commit()
        self.stage("crates/src/generated.rs", LIMIT + 1)
        self.write("crates/src/.gitattributes", b"/generated.rs -token-limit\n")
        self.git("add", "--", "crates/src/.gitattributes")
        self.check()
        head = self.commit()
        self.git("rm", "--quiet", "crates/src/.gitattributes")
        self.check("--all", status=1)
        self.check("--range", base, head)

    def test_audit_and_clean_commit_range(self) -> None:
        self.stage("crates/old.rs", LIMIT + 1)
        base = self.commit()
        self.stage("crates/test-data/large.json", LIMIT + 1)
        self.stage("Cargo.lock", LIMIT + 1)
        self.stage("outside.rs", LIMIT + 1)
        self.check()
        head = self.commit()
        self.check("--range", base, head)
        self.assertIn("crates/old.rs", self.check("--all", status=1))
        self.stage("crates/new.rs", LIMIT + 2)
        head = self.commit()
        self.check()
        errors = self.check("--range", base, head, status=1)
        self.assertIn("'crates/new.rs' has 20,002 committed bytes", errors)
        self.assertNotIn("crates/old.rs", errors)

    def test_range_before_workspace_move(self) -> None:
        base = self.commit()
        self.stage("rust/crates/example/src/old.rs", LIMIT + 1)
        head = self.commit()
        self.check("--all")
        errors = self.check("--range", base, head, status=1)
        self.assertIn(
            "'rust/crates/example/src/old.rs' has 20,001 committed bytes", errors
        )

    def test_pre_commit_stops_before_cargo(self) -> None:
        for path in (
            "justfile",
            ".githooks/pre-commit",
            ".githooks/check-staged-file-size",
        ):
            target = self.repo / path
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(ROOT / path, target)
        self.stage("crates/too-large.rs", LIMIT + 1)
        self.write("bin/cargo", b"#!/bin/sh\ntouch cargo-called\nexit 1\n")
        (self.repo / "bin/cargo").chmod(0o755)
        environment = dict(
            os.environ, PATH=str(self.repo / "bin") + os.pathsep + os.environ["PATH"]
        )
        result = subprocess.run(
            ["git", "commit", "-m", "Reject oversized source"],
            cwd=self.repo,
            capture_output=True,
            text=True,
            env=environment,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("'crates/too-large.rs' has 20,001 staged bytes", result.stderr)
        self.assertFalse((self.repo / "cargo-called").exists())


if __name__ == "__main__":
    unittest.main()
