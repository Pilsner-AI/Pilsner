"""Regression checks for package fixtures with a Docker daemon outside the runner."""
from contextlib import redirect_stderr, redirect_stdout
import io
from pathlib import Path
import subprocess
import tarfile
import tempfile
import unittest
from unittest.mock import patch

import packages


class SmokeTest(unittest.TestCase):
    def test_fixtures_cross_docker_api_without_host_paths(self):
        with tempfile.TemporaryDirectory() as directory:
            token = Path(directory) / "token"
            token.write_text("fixture value")
            token.chmod(0o444)

            def daemon(*args, **options):
                self.assertFalse(any(directory in arg for arg in args))
                if args[0] == "run":
                    self.assertEqual(args[args.index("--network") + 1], "none")
                    self.assertEqual(args[args.index("--entrypoint") + 1], "/bin/tar")
                    with tarfile.open(fileobj=io.BytesIO(options["input"])) as archive:
                        self.assertEqual(archive.getnames(), ["token"])
                        self.assertEqual(archive.getmember("token").mode, 0o444)
                        self.assertEqual(archive.extractfile("token").read(), b"fixture value")
                if args[0] == "create":
                    self.assertNotIn("--rm", args)
                    self.assertEqual(args[args.index("--network") + 1], "none")
                    self.assertTrue(args[args.index("--mount") + 1].endswith(",readonly"))
                stdout = b"10001\n" if "id" in args else b'{"status":"ok"}'
                return subprocess.CompletedProcess(args, 0, stdout, b"")

            with patch.object(packages, "docker", side_effect=daemon) as docker, redirect_stdout(io.StringIO()):
                packages.smoke("hub", 7880, "healthz", b'"status":"ok"', files=(token,))

        actions = [call.args[:2] for call in docker.call_args_list]
        self.assertEqual(actions[0], ("volume", "create"))
        self.assertEqual(actions[-2:], [("rm", "-f"), ("volume", "rm")])

    def test_early_exit_reports_root_cause_and_redacts_token_before_cleanup(self):
        def daemon(*args, **options):
            result = {
                "exec": (1, b"", b"container is not running"),
                "inspect": (0, b"exited 23\n", b""),
                "logs": (0, b"", b"failed to load fixture private-token\n"),
            }.get(args[0], (0, b"", b""))
            return subprocess.CompletedProcess(args, *result)

        error = io.StringIO()
        with patch.object(packages, "docker", side_effect=daemon) as docker, redirect_stderr(error):
            with self.assertRaisesRegex(RuntimeError, "fixture exited 23"):
                packages.smoke("hub", 7880, "healthz", b"ok", redact=("private-token",))

        commands = [call.args[0] for call in docker.call_args_list]
        self.assertEqual(commands, ["create", "start", "exec", "inspect", "logs", "rm"])
        self.assertIn("failed to load fixture [redacted]", error.getvalue())
        self.assertNotIn("private-token", error.getvalue())

    def test_logs_failure_does_not_replace_start_error(self):
        def daemon(*args, **options):
            if args[0] == "start":
                raise subprocess.CalledProcessError(37, args)
            return subprocess.CompletedProcess(args, int(args[0] == "logs"), b"", b"")

        with patch.object(packages, "docker", side_effect=daemon) as docker, redirect_stderr(io.StringIO()):
            with self.assertRaises(subprocess.CalledProcessError) as raised:
                packages.smoke("hub", 7880, "healthz", b"ok")

        self.assertEqual(raised.exception.returncode, 37)
        self.assertEqual([call.args[0] for call in docker.call_args_list], ["create", "start", "logs", "rm"])


if __name__ == "__main__":
    unittest.main()
