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


class BuildRecoveryTest(unittest.TestCase):
    digest = b"95b525b968ec1a58478932162fad1605a905f0833064f2aff3b1b0b051c238c7"
    missing_content = b"NotFound: content digest sha256:" + digest + b": not found"
    missing_image = b'unable to find image "sha256:' + digest + b'"'

    def build(self, env):
        return packages.build_image(Path("/fixture"), "Dockerfile", "host", "fixture:host", env)

    def process(self, diagnostic, status=1):
        class Process:
            stderr = io.BytesIO(diagnostic)

            def __enter__(self):
                return self

            def __exit__(self, *_):
                self.stderr.close()

            def wait(self):
                return status

        return Process()

    def test_legacy_retries_exact_terminal_errors_once_and_forwards_logs(self):
        env = {"DOCKER_BUILDKIT": "0"}
        for final in (self.missing_content, b"Error response from daemon: " + self.missing_image):
            with self.subTest(line=final):
                long_line = b"release output " * packages.LEGACY_BUILD_TAIL
                diagnostic = long_line + b"\n" + final + b"\r\n"
                stderr = io.StringIO()
                with patch.object(packages.subprocess, "Popen", return_value=self.process(diagnostic)) as first, \
                     patch.object(packages, "docker") as docker, redirect_stderr(stderr):
                    self.build(env)
                args = first.call_args.args[0]
                self.assertEqual(args[:2], ["docker", "build"])
                self.assertNotIn("--no-cache", args)
                self.assertNotIn("stdout", first.call_args.kwargs)
                docker.assert_called_once()
                self.assertEqual(tuple(map(str, docker.call_args.args)),
                                 ("build", "--no-cache", *args[2:]))
                self.assertEqual(docker.call_args.kwargs, {"env": env})
                self.assertTrue(stderr.getvalue().startswith(diagnostic.decode("ascii")))
                self.assertIn("rebuilding once without cache", stderr.getvalue())

    def test_no_retry_for_unrelated_errors_or_incomplete_matches(self):
        env = {"DOCKER_BUILDKIT": "0"}
        for diagnostic, status in (
            (b"error: could not compile fixture", 3),
            (b"apt-get failed; repository signature verification failed", 100),
            (self.missing_content + b"\nerror: test failed", 4),
            (b"unable to find image \"ubuntu:missing\"", 1),
            (b"NotFound: content digest sha256:a0: not found", 1),
            (b"x" * packages.LEGACY_BUILD_TAIL + self.missing_image, 1),
            (self.missing_image, -15),
        ):
            with self.subTest(status=status, diagnostic=diagnostic[-200:]), \
                 patch.object(packages.subprocess, "Popen", return_value=self.process(diagnostic, status)), \
                 patch.object(packages, "docker") as docker, redirect_stderr(io.StringIO()):
                with self.assertRaises(subprocess.CalledProcessError) as raised:
                    self.build(env)
                self.assertEqual(raised.exception.returncode, status)
                docker.assert_not_called()

    def test_retry_failure_keeps_original_cause_and_does_not_retry_again(self):
        failure = subprocess.CalledProcessError(8, ["docker", "build", "--no-cache"])
        with patch.object(packages.subprocess, "Popen", return_value=self.process(self.missing_image, 7)), \
             patch.object(packages, "docker", side_effect=failure) as docker, redirect_stderr(io.StringIO()):
            with self.assertRaises(subprocess.CalledProcessError) as raised:
                self.build({"DOCKER_BUILDKIT": "0"})
        self.assertIs(raised.exception, failure)
        self.assertEqual(raised.exception.__cause__.returncode, 7)
        docker.assert_called_once()

    def test_buildkit_keeps_existing_route_and_legacy_success_does_not_retry(self):
        for env in ({}, {"DOCKER_BUILDKIT": "1"}):
            with patch.object(packages.subprocess, "Popen") as popen, patch.object(packages, "docker") as docker:
                self.build(env)
            popen.assert_not_called()
            docker.assert_called_once()
            self.assertNotIn("--no-cache", docker.call_args.args)
        with patch.object(packages.subprocess, "Popen", return_value=self.process(self.missing_image, 0)), \
             patch.object(packages, "docker") as docker, redirect_stderr(io.StringIO()):
            self.build({"DOCKER_BUILDKIT": "0"})
        docker.assert_not_called()


if __name__ == "__main__":
    unittest.main()
