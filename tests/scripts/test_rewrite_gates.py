"""Exercise Make validation with disposable Git repositories and CMake targets."""

import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]


class RewriteGates(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.repo = Path(scratch.name)
        # A hook can export the caller's index or worktree to every child process.
        self.env = {key: value for key, value in os.environ.items() if not key.startswith("GIT_")}
        self.env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)
        shutil.copy(ROOT / "Makefile", self.repo)
        (self.repo / "scripts").mkdir()
        shutil.copy(ROOT / "scripts/cpp_intersection.py", self.repo / "scripts")
        self.command("git", "init", "-q")
        self.command("git", "config", "commit.gpgsign", "false")
        self.command("git", "config", "core.hooksPath", "/dev/null")
        self.command("git", "config", "user.name", "Test")
        self.command("git", "config", "user.email", "test@localhost")

    def command(self, *args, success=True):
        result = subprocess.run(args, cwd=self.repo, env=self.env, capture_output=True, text=True)
        self.assertEqual(result.returncode == 0, success, (args, result.stdout, result.stderr))
        return result.stdout

    def commit(self, message):
        self.command("git", "add", ".")
        self.command("git", "commit", "-qm", message)

    def test_upstream_tree_membership(self):
        original = self.repo / "original file"
        original.write_text("one\n")
        self.commit("upstream")
        self.command("git", "branch", "upstream-main")
        added = self.repo / "rewrite-only"
        added.write_text("one\n")
        self.commit("base")
        self.command("git", "tag", "base")
        original.write_text("two\n")
        added.write_text("two\n")
        self.commit("head")
        self.command("git", "tag", "head")
        listing = self.command("make", "-s", "cpp-intersection-list",
                               "CPP_INTERSECTION_BASE=base", "CPP_INTERSECTION_HEAD=head")
        self.assertEqual(listing, "original file\n")
        patch = self.repo / "result.patch"
        self.command("make", "cpp-intersection-patch", "FROM=base", "TO=head",
                     f"CPP_INTERSECTION_PATCH={patch}")
        self.assertNotIn("rewrite-only", patch.read_text())
        self.command("git", "checkout", "-q", "upstream-main")
        self.command("make", "-f", ROOT / "Makefile", "cpp-reference-apply-intersection", "FROM=base", "TO=head")
        self.assertEqual(self.command("git", "diff", "--cached", "--name-only"), "original file\n")
        self.assertEqual(original.read_text(), "two\n")

    def test_staged_whitespace(self):
        path = self.repo / "example.txt"
        path.write_text("base\n")
        self.commit("base")
        path.write_text("trailing \n")
        self.command("git", "add", path.name)
        for contents in ["trailing \n", "fixed\n"]:
            path.write_text(contents)
            output = self.command("sh", ROOT / ".githooks/pre-commit", success=False)
            self.assertIn("trailing whitespace", output)
        self.command("git", "add", path.name)
        path.write_text("unstaged \n")
        self.command("make", "check-staged-whitespace")
        self.command("git", "diff", "--check", success=False)

    def test_required_subsystem_tests(self):
        build = self.repo / "build"
        (self.repo / "CMakeLists.txt").write_text(
            "cmake_minimum_required(VERSION 3.16)\nproject(gate NONE)\n"
            "option(RUSTAXA_ENABLE \"Enable Rust\" ON)\n"
            "add_custom_target(good)\nadd_custom_target(bad COMMAND ${CMAKE_COMMAND} -E false)\n"
            "add_custom_target(fail_test)\nadd_custom_target(absent_bin)\n"
        )
        self.command("cmake", "-S", ".", "-B", build)
        (build / "bin").mkdir()
        marker = self.repo / "executed"
        for name in ["good", "bad", "fail_test"]:
            path = build / "bin" / name
            path.write_text(f"#!/bin/sh\necho {name} >> \"{marker}\"\nexit {int(name == 'fail_test')}\n")
            os.chmod(path, 0o755)

        def validate(tests, success=False):
            self.command("make", "-o", "rewrite-validate-fast", "rewrite-validate-consensus",
                         f"BUILD_OUTPUT_DIR={build}", f"REWRITE_CONSENSUS_TESTS={tests}", success=success)

        for tests in ["", "missing good", "bad good", "absent_bin good"]:
            validate(tests)
            self.assertFalse(marker.exists())
        validate("fail_test good")
        self.assertEqual(marker.read_text(), "fail_test\n")
        marker.unlink()
        validate("good", success=True)
        marker.unlink()
        self.command("cmake", "-S", ".", "-B", build, "-DRUSTAXA_ENABLE=OFF")
        validate("good")
        self.assertFalse(marker.exists())


if __name__ == "__main__":
    unittest.main()
