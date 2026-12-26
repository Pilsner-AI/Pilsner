"""Regression tests for the runner's resumable source archive downloader."""
import gzip
from http.client import IncompleteRead
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).parent))
import download_archive


class Response:
    def __init__(self, status, headers, body, interrupted=False):
        self.status = status
        self.headers = headers
        self.body = body
        self.interrupted = interrupted

    def __enter__(self):
        return self

    def __exit__(self, *_):
        return False

    def read(self, _size):
        body, self.body = self.body, b""
        if self.interrupted:
            self.interrupted = False
            raise IncompleteRead(body, 1)
        return body

    def getcode(self):
        return self.status


class ResumableServer:
    def __init__(self, payload, ignore_range=False):
        self.payload = payload
        self.requests = []
        self.ignore_range = ignore_range

    def __call__(self, request, timeout):
        del timeout
        range_header = request.get_header("Range")
        self.requests.append(range_header)
        if not range_header or self.ignore_range:
            body = self.payload[: len(self.payload) // 2]
            if self.ignore_range:
                body = self.payload
            return Response(200, {"Content-Length": str(len(self.payload))}, body)
        start = int(range_header.removeprefix("bytes=").removesuffix("-"))
        return Response(
            206,
            {"Content-Range": f"bytes {start}-{len(self.payload) - 1}/{len(self.payload)}"},
            self.payload[start:],
        )


class DownloadArchiveTest(unittest.TestCase):
    def setUp(self):
        content = b"pilsner archive fixture\n" * 32
        stream = gzip.compress(content)
        self.payload = stream
        self.url = "https://codeload.github.com/Pilsner-AI/Pilsner-Private/tar.gz/abc"
        self.root = Path("/srv/meshify/.meshify-work/build/pilsner/test-tmp")
        self.root.mkdir(mode=0o700, parents=True, exist_ok=True)

    def test_interrupted_transfer_resumes_with_range(self):
        server = ResumableServer(self.payload)
        with tempfile.TemporaryDirectory(dir=self.root) as directory, patch.object(download_archive, "urlopen", server):
            output = Path(directory) / "source.tar.gz"
            download_archive.download(self.url, output)
            self.assertEqual(output.read_bytes(), self.payload)
            self.assertEqual(server.requests[0], None)
            self.assertTrue(server.requests[1].startswith("bytes="))
            self.assertFalse(output.with_name(output.name + ".partial").exists())

    def test_chunked_read_failure_keeps_partial_bytes(self):
        server = ResumableServer(self.payload)
        original = server

        def interrupted(request, timeout):
            response = original(request, timeout)
            if len(original.requests) == 1:
                response.interrupted = True
            return response

        with tempfile.TemporaryDirectory(dir=self.root) as directory, patch.object(download_archive, "urlopen", interrupted):
            output = Path(directory) / "source.tar.gz"
            download_archive.download(self.url, output)
            self.assertEqual(output.read_bytes(), self.payload)
            self.assertTrue(original.requests[1].startswith("bytes="))

    def test_corrupt_partial_is_discarded_and_restarted(self):
        server = ResumableServer(self.payload)
        with tempfile.TemporaryDirectory(dir=self.root) as directory, patch.object(download_archive, "urlopen", server):
            output = Path(directory) / "source.tar.gz"
            output.with_name(output.name + ".partial").write_bytes(b"corrupt")
            download_archive.download(self.url, output)
            self.assertEqual(output.read_bytes(), self.payload)
            self.assertIsNotNone(server.requests[0])
            self.assertIn(None, server.requests[1:])

    def test_ignored_range_restarts_from_a_full_response(self):
        server = ResumableServer(self.payload, ignore_range=True)
        with tempfile.TemporaryDirectory(dir=self.root) as directory, patch.object(download_archive, "urlopen", server):
            output = Path(directory) / "source.tar.gz"
            output.with_name(output.name + ".partial").write_bytes(b"partial")
            download_archive.download(self.url, output)
            self.assertEqual(output.read_bytes(), self.payload)
            self.assertTrue(server.requests[0].startswith("bytes="))
            self.assertIsNone(server.requests[1])

    def test_github_url_validation(self):
        with tempfile.TemporaryDirectory(dir=self.root) as directory:
            output = Path(directory) / "source.tar.gz"
            with self.assertRaises(ValueError):
                download_archive.download("https://example.invalid/archive", output)


if __name__ == "__main__":
    unittest.main()
