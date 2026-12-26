#!/usr/bin/env python3
"""Run one bounded local stage, issue, or collect pass on private spools."""
import argparse
import fcntl
import heapq
import json
import os
from pathlib import Path
import re
import selectors
import stat
import subprocess
import tempfile
import time


REQUEST_MAX = 4_096
REPLY_MAX = 280_000
SCAN_MAX = 10_000
TIMEOUT = 15
INVOICE = re.compile(r"in_[A-Za-z0-9_-]{1,117}")
ORG = re.compile(r"[A-Za-z0-9_-]{1,120}")


class WorkerError(Exception):
    pass


def require(condition, reason):
    if not condition:
        raise WorkerError(reason)


def child_json(command, maximum):
    # Bound both output size and wall time; never print a child's raw output.
    with subprocess.Popen(
        command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL
    ) as child, selectors.DefaultSelector() as selector:
        try:
            selector.register(child.stdout, selectors.EVENT_READ)
            output = bytearray()
            deadline = time.monotonic() + TIMEOUT
            while True:
                left = deadline - time.monotonic()
                require(left > 0 and selector.select(left), "command timed out")
                chunk = os.read(child.stdout.fileno(), min(65_536, maximum + 1 - len(output)))
                if not chunk:
                    break
                output.extend(chunk)
                require(len(output) <= maximum, "command output exceeds limit")
            require(child.wait(timeout=max(0, deadline - time.monotonic())) == 0, "command failed")
            return json.loads(output)
        except (UnicodeError, ValueError) as error:
            raise WorkerError("invalid command output") from error
        except subprocess.TimeoutExpired as error:
            raise WorkerError("command timed out") from error
        finally:
            if child.poll() is None:
                child.kill()


def read_file(path, limit):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as source:
        status = os.fstat(fd)
        require(stat.S_ISREG(status.st_mode) and status.st_mode & 0o077 == 0, "file is not private and regular")
        data = source.read(limit + 1)
        require(len(data) <= limit, "file exceeds limit")
        return data, status


def sync(directory):
    fd = os.open(directory, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def publish(path, envelope, limit):
    data = json.dumps(envelope, separators=(",", ":"), ensure_ascii=False).encode()
    require(len(data) <= limit, "envelope exceeds limit")
    with tempfile.NamedTemporaryFile(prefix=".partial-", dir=path.parent) as file:
        file.write(data)
        file.flush()
        os.fsync(file.fileno())
        try:
            os.link(file.name, path)
        except FileExistsError:
            existing, _ = read_file(path, limit)
            require(existing == data, "different envelope already exists")
        sync(path.parent)


def consume(path, original):
    current = path.lstat()
    require(
        (current.st_dev, current.st_ino) == (original.st_dev, original.st_ino),
        "input changed during processing",
    )
    path.unlink()
    sync(path.parent)


def directory(path):
    path = path.resolve(strict=True)
    mode = path.stat().st_mode
    require(stat.S_ISDIR(mode) and mode & 0o077 == 0, "spool must be a private directory")
    return path


def lock(path):
    fd = os.open(path / ".worker.lock", os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW | os.O_NONBLOCK, 0o600)
    handle = os.fdopen(fd, "rb")
    try:
        mode = os.fstat(fd).st_mode
        require(stat.S_ISREG(mode) and mode & 0o077 == 0, "worker lock must be private and regular")
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        return handle
    except BaseException:
        handle.close()
        raise


def item_id(receipt, field, pattern):
    value = receipt.get(field) if isinstance(receipt, dict) else None
    require(isinstance(value, str) and pattern.fullmatch(value), "invalid receipt identifier")
    return value


def envelope_receipt(envelope):
    require(isinstance(envelope, dict) and envelope.get("version") == 1, "invalid envelope")
    value = envelope.get("receipt")
    require(isinstance(value, dict), "invalid receipt")
    return value


def files(path, after, limit):
    def candidates():
        with os.scandir(path) as entries:
            for index, entry in enumerate(entries):
                require(index < SCAN_MAX, "spool entry limit exceeded")
                if entry.name.endswith(".json"):
                    invoice = entry.name[:-5]
                    if invoice > after and INVOICE.fullmatch(invoice):
                        yield invoice

    return heapq.nsmallest(limit, candidates())


def report_batch(mode, items, handle):
    summary = {"mode": mode, "processed": 0, "failed": [], "last": None}
    if mode == "collect":
        summary.update(published=0, historical=0, duplicates=0)
    for item in items:
        summary["last"] = item
        try:
            result = handle(item)
            summary["processed"] += 1
            if mode == "collect":
                summary["published" if result["published"] else "historical"] += 1
                summary["duplicates"] += int(result["duplicate"])
        except (WorkerError, OSError, UnicodeError, ValueError, RecursionError) as error:
            reason = str(error) if isinstance(error, WorkerError) else "local file or envelope error"
            summary["failed"].append({"item": item, "reason": reason})
    print(json.dumps(summary, separators=(",", ":")))
    return int(bool(summary["failed"]))


def main(args):
    incoming = directory(args.inbox) if hasattr(args, "inbox") else None
    outgoing = directory(args.outbox) if hasattr(args, "outbox") else None
    require(incoming != outgoing, "input and output spools must differ")
    private = [
        getattr(args, name) for name in ("db", "ledger", "trust_file", "handoff_key_file", "key_file")
        if hasattr(args, name)
    ]
    require(
        all(not file.resolve().is_relative_to(spool) for file in private for spool in (incoming, outgoing) if spool),
        "credentials and databases must be outside the spools",
    )
    if args.mode == "issue":
        require(not os.path.samefile(args.key_file, args.handoff_key_file), "signing and handoff keys must differ")
    handoff = ["--handoff-key-file", args.handoff_key_file]
    with lock(incoming or outgoing):
        if args.mode == "stage":
            billing = [args.billing, "--db", args.db]
            page = child_json(
                billing + ["pending-fulfillment", "--after", args.after, "--limit", str(args.limit)],
                args.limit * REQUEST_MAX + 2,
            )
            require(isinstance(page, list) and len(page) <= args.limit, "invalid pending page")
            pending = {item_id(row, "organization", ORG): row for row in page}
            require(list(pending) == sorted(pending) and len(pending) == len(page), "invalid pending order")

            def stage(org):
                value = child_json(billing + ["export-fulfillment", org] + handoff, REQUEST_MAX)
                receipt = envelope_receipt(value)
                require(receipt == pending[org], "current invoice changed; retry the organization")
                invoice = item_id(receipt, "invoice_id", INVOICE)
                publish(outgoing / (invoice + ".json"), value, REQUEST_MAX)

            return report_batch(args.mode, pending, stage)

        batch = files(incoming, args.after, args.limit)

        def process(invoice):
            path = incoming / (invoice + ".json")
            data, status = read_file(path, REQUEST_MAX if args.mode == "issue" else REPLY_MAX)
            receipt = envelope_receipt(json.loads(data))
            require(item_id(receipt, "invoice_id", INVOICE) == invoice, "envelope invoice does not match filename")
            # Give the child an immutable local snapshot of the bytes just checked.
            with tempfile.NamedTemporaryFile(prefix="pilsner-fulfillment-") as snapshot:
                snapshot.write(data)
                snapshot.flush()
                if args.mode == "issue":
                    reply = child_json(
                        [args.issuer, "--ledger", args.ledger, "--key-id", args.key_id, "--key-file",
                         args.key_file, "fulfill", snapshot.name] + handoff,
                        REPLY_MAX + 1,  # Single trailing newline emitted by the issuer.
                    )
                    require(envelope_receipt(reply) == receipt, "issuer replied to a different receipt")
                    publish(outgoing / path.name, reply, REPLY_MAX)
                else:
                    result = child_json(
                        [args.billing, "--db", args.db, "import-fulfillment", snapshot.name,
                         "--trust-file", args.trust_file] + handoff,
                        REQUEST_MAX,
                    )
                    require(
                        isinstance(result, dict) and result.get("invoice_id") == invoice
                        and isinstance(result.get("published"), bool) and isinstance(result.get("duplicate"), bool),
                        "unexpected import outcome",
                    )
            consume(path, status)
            return result if args.mode == "collect" else None

        return report_batch(args.mode, batch, process)


def options():
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_subparsers(dest="mode", required=True)
    for mode in ("stage", "issue", "collect"):
        command = modes.add_parser(mode)
        command.add_argument("--handoff-key-file", type=Path, required=True)
        command.add_argument("--limit", type=int, choices=range(1, 101), default=25, metavar="1..100")
        command.add_argument("--after", default="", help="organization cursor for stage; invoice cursor otherwise")
        if mode == "issue":
            command.add_argument("--issuer", type=Path, required=True)
            command.add_argument("--ledger", type=Path, required=True)
            command.add_argument("--key-id", required=True)
            command.add_argument("--key-file", type=Path, required=True)
        else:
            command.add_argument("--billing", type=Path, required=True)
            command.add_argument("--db", type=Path, required=True)
        if mode != "stage":
            command.add_argument("--inbox", type=Path, required=True)
        if mode != "collect":
            command.add_argument("--outbox", type=Path, required=True)
        else:
            command.add_argument("--trust-file", type=Path, required=True)
    args = parser.parse_args()
    pattern = ORG if args.mode == "stage" else INVOICE
    if args.after and not pattern.fullmatch(args.after):
        parser.error("invalid cursor")
    if args.mode == "issue":
        args.issuer = args.issuer.resolve()
    else:
        args.billing = args.billing.resolve()
    return args


if __name__ == "__main__":
    try:
        raise SystemExit(main(options()))
    except (WorkerError, OSError) as error:
        print(json.dumps({"error": str(error) if isinstance(error, WorkerError) else "worker setup failed"}))
        raise SystemExit(1) from None
