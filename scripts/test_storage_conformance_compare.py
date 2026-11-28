"""Test the storage conformance comparator through its command-line interface."""

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from storage_conformance_compare import EXPECTED_V1_KEYS


COMPARATOR = Path(__file__).with_name("storage_conformance_compare.py")


class StorageConformanceCompareTests(unittest.TestCase):
    def setUp(self):
        fixture = tempfile.TemporaryDirectory()
        self.addCleanup(fixture.cleanup)
        self.cpp = Path(fixture.name) / "cpp.json"
        self.rust = Path(fixture.name) / "rust.json"
        self.entries = [
            {"key": key, "value": str(index)}
            for index, key in enumerate(sorted(EXPECTED_V1_KEYS))
        ]
        self.write_transcript(self.cpp, self.entries)
        self.write_transcript(self.rust, self.entries)

    def write_transcript(self, path, entries):
        path.write_text(json.dumps({"version": 1, "entries": entries}), encoding="utf-8")

    def compare(self, expected_status):
        result = subprocess.run(
            [sys.executable, COMPARATOR, self.cpp, self.rust],
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, expected_status, result.stderr)
        return result

    def test_reordered_complete_transcripts_match(self):
        self.assertEqual(len(self.entries), 52)
        self.write_transcript(self.rust, list(reversed(self.entries)))
        self.assertIn("transcripts match", self.compare(0).stdout)

    def test_identical_incomplete_transcripts_fail(self):
        for entries in ([], self.entries[1:]):
            with self.subTest(count=len(entries)):
                self.write_transcript(self.cpp, entries)
                self.write_transcript(self.rust, entries)
                self.assertIn(self.entries[0]["key"], self.compare(1).stderr)

    def test_invalid_observation_keys_fail(self):
        key = self.entries[0]["key"]
        for entry, diagnostic in (
            (self.entries[0], f"duplicate observation key {key!r}"),
            ({"key": "unexpected", "value": "0"}, "unexpected observation key"),
        ):
            with self.subTest(diagnostic=diagnostic):
                self.write_transcript(self.rust, [*self.entries, entry])
                result = self.compare(1)
                self.assertIn("rust.json", result.stderr)
                self.assertIn(diagnostic, result.stderr)

    def test_invalid_transcript_format_fails(self):
        for raw, diagnostic in (
            ('{"version":1', "Expecting"),
            ('{"entries":[]}', "expected transcript version 1"),
            ('{"version":true,"entries":[]}', "expected transcript version 1"),
            ('{"version":1}', "expected an entries array"),
            ('{"version":1,"entries":{}}', "expected an entries array"),
            ('{"version":2,"version":1,"entries":[]}', "duplicate JSON field"),
        ):
            with self.subTest(raw=raw):
                self.rust.write_text(raw, encoding="utf-8")
                self.assertIn(diagnostic, self.compare(1).stderr)

    def test_invalid_entry_fails(self):
        self.entries[0]["value"] = 0
        self.write_transcript(self.cpp, self.entries)
        result = self.compare(1)
        self.assertIn("cpp.json", result.stderr)
        self.assertIn("entry 1 must have a string key and value", result.stderr)

    def test_value_mismatch_reports_the_observation(self):
        key = self.entries[0]["key"]
        self.entries[0]["value"] = "changed"
        self.write_transcript(self.rust, self.entries)
        result = self.compare(1)
        self.assertIn(key, result.stderr)
        self.assertIn("C++ '0'", result.stderr)
        self.assertIn("Rust 'changed'", result.stderr)

    def test_missing_transcript_fails(self):
        self.rust.unlink()
        self.assertIn("rust.json", self.compare(1).stderr)


if __name__ == "__main__":
    unittest.main()
