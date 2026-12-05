import argparse
import contextlib
import io
import json
import runpy
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch


class CheckSimulationTest(unittest.TestCase):
    def setUp(self) -> None:
        script = Path(__file__).parents[1] / "check-simulation"
        self.main = runpy.run_path(str(script))["main"]
        self.script = self.main.__globals__
        self.project = self.script["Project"]

    def test_wait_reads_job_exit_status_from_scoped_container(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            project = self.project(
                "check-owned",
                argparse.Namespace(
                    artifacts=root / "evidence",
                    state_dir=root / "state",
                    profile="demo",
                    timeout=5,
                    validator_image="validator",
                    tools_image="tools",
                ),
            )
            project.evidence.mkdir(parents=True)
            with patch.object(
                project,
                "invoke",
                side_effect=[
                    subprocess.CompletedProcess([], 0, "abcdef\n"),
                    subprocess.CompletedProcess([], 0, "1\n"),
                ],
            ) as invoke:
                self.assertEqual(project.wait("init"), 1)
            self.assertEqual(
                invoke.call_args_list[0].args[0],
                [
                    "docker",
                    "ps",
                    "--all",
                    "--filter",
                    "label=com.docker.compose.project=check-owned",
                    "--filter",
                    "label=com.docker.compose.service=init",
                    "--quiet",
                ],
            )
            self.assertEqual(
                invoke.call_args_list[1].args[0], ["docker", "wait", "abcdef"]
            )
            self.assertEqual((project.evidence / "init.exit-status").read_text(), "1\n")

    def test_checks_loopback_when_provider_returns_port_without_address(self) -> None:
        project = self.project(
            "check-owned",
            argparse.Namespace(
                artifacts=Path("evidence"),
                state_dir=Path("state"),
                profile="demo",
                timeout=5,
                validator_image="validator",
                tools_image="tools",
            ),
        )
        binding = {"HostIp": "127.0.0.1", "HostPort": "36130"}
        inspected = [{"NetworkSettings": {"Ports": {"7777/tcp": [binding]}}}]
        with (
            patch.object(
                project,
                "compose",
                return_value=subprocess.CompletedProcess([], 0, "36130\n"),
            ),
            patch.object(project, "container_id", return_value="abcdef"),
            patch.object(project, "invoke") as invoke,
        ):
            invoke.return_value = subprocess.CompletedProcess(
                [], 0, json.dumps(inspected)
            )
            self.assertEqual(project.endpoint("rpc-node-0"), "http://127.0.0.1:36130")
            binding["HostIp"] = "0.0.0.0"
            invoke.return_value = subprocess.CompletedProcess(
                [], 0, json.dumps(inspected)
            )
            with self.assertRaisesRegex(RuntimeError, "invalid published RPC address"):
                project.endpoint("rpc-node-0")

    def test_init_failure_prevents_node_start(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            project = self.project(
                "check-owned",
                argparse.Namespace(
                    artifacts=root / "evidence",
                    state_dir=root / "state",
                    profile="demo",
                    timeout=5,
                    validator_image="validator",
                    tools_image="tools",
                ),
            )
            with (
                patch.object(project, "compose") as compose,
                patch.object(project, "wait", return_value=1) as wait,
                self.assertRaisesRegex(RuntimeError, "init exited with status 1"),
            ):
                project.start()
            compose.assert_called_once_with("up", "-d", "--no-build", "init")
            wait.assert_called_once_with("init")

    def test_rejects_state_and_evidence_overlap_through_symlink(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            state = Path(directory) / "state"
            state.mkdir()
            evidence = Path(directory) / "evidence"
            evidence.symlink_to(state, target_is_directory=True)
            with (
                patch.object(
                    sys,
                    "argv",
                    [
                        "check-simulation",
                        "--state-dir",
                        str(state),
                        "--artifacts",
                        str(evidence),
                    ],
                ),
                patch.object(self.project, "compose") as compose,
                contextlib.redirect_stderr(io.StringIO()) as errors,
                self.assertRaises(SystemExit) as exit_status,
            ):
                self.main()
            self.assertEqual(exit_status.exception.code, 2)
            self.assertIn("must be disjoint", errors.getvalue())
            compose.assert_not_called()
            self.assertEqual(list(state.iterdir()), [])

    def test_interrupt_preserves_state_evidence_and_exact_resume_command(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            state = root / "state"
            evidence = root / "evidence"
            args = [
                "check-simulation",
                "--state-dir",
                str(state),
                "--artifacts",
                str(evidence),
            ]
            with (
                patch.object(sys, "argv", args),
                patch.dict(self.script, {"check_projects": self.interrupt}),
                patch.object(self.project, "collect", autospec=True) as collect,
                patch.object(self.project, "down", autospec=True) as down,
                contextlib.redirect_stderr(io.StringIO()) as errors,
                self.assertRaises(KeyboardInterrupt),
            ):
                self.main()
            projects = [call.args[0] for call in collect.call_args_list]
            self.assertEqual(projects, [call.args[0] for call in down.call_args_list])
            self.assertEqual(len(projects), 2)
            for project in projects:
                self.assertTrue((state / project.name).is_dir())
                self.assertIn(str(project.state), errors.getvalue())
                resume = (evidence / project.name / "resume.txt").read_text()
                self.assertIn(f"docker compose -p {project.name}", resume)
                self.assertIn("compose.integration.yaml up -d --no-build init", resume)
                self.assertIn(
                    "compose.integration.yaml up -d --no-deps --no-build consensus-node-0",
                    resume,
                )
                self.assertIn(
                    f"docker ps --all --filter label=com.docker.compose.project={project.name}",
                    resume,
                )
                self.assertIn("--filter label=com.docker.compose.service=ready", resume)
                self.assertIn("--filter label=com.docker.compose.service=init", resume)
                self.assertIn('docker wait "$init_id"', resume)
                self.assertIn('docker wait "$ready_id"', resume)

    def test_pass_resets_only_its_disposable_state(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            state = root / "state"
            evidence = root / "evidence"
            other = state / "other-project"
            other.mkdir(parents=True)
            (other / "keep").write_text("keep")
            args = [
                "check-simulation",
                "--profile",
                "demo",
                "--state-dir",
                str(state),
                "--artifacts",
                str(evidence),
            ]
            with (
                patch.object(sys, "argv", args),
                patch.dict(self.script, {"check_projects": lambda *_: None}),
                patch.object(self.project, "collect", autospec=True),
                patch.object(self.project, "down", autospec=True),
                contextlib.redirect_stdout(io.StringIO()) as output,
            ):
                self.main()
            report = json.loads(output.getvalue())
            self.assertEqual(report["result"], "passed")
            self.assertEqual(list(state.iterdir()), [other])
            self.assertEqual((other / "keep").read_text(), "keep")
            self.assertTrue((Path(report["artifacts"][0]) / "resume.txt").is_file())

    @staticmethod
    def interrupt(*_: object) -> None:
        raise KeyboardInterrupt
