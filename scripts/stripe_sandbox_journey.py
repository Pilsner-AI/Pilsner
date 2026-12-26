#!/usr/bin/env python3
"""Exercise the private billing and issuer binaries against an isolated Stripe test profile."""

import argparse
from contextlib import ExitStack
import json
import os
from pathlib import Path
import re
import secrets
import socket
import sqlite3
import stat
import string
import subprocess
import sys
import tempfile
import threading
import time
import tomllib
import urllib.error
import urllib.request

from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey


ROOT = Path(__file__).resolve().parents[1]


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def command(arguments, label, *, data=None, timeout=90):
    process = subprocess.run(arguments, capture_output=True, input=data, timeout=timeout, cwd=ROOT)
    if process.returncode and label == "Hosted sandbox form":
        failure = re.search(rb"Sandbox form did not complete at: ([a-z ]+)\n", process.stderr)
        if failure:
            raise RuntimeError(label + ": " + failure.group(1).decode())
        if b"requires a sandbox Checkout" in process.stderr:
            raise RuntimeError("Checkout returned a URL outside the supported test-session format")
    require(process.returncode == 0, label + " failed")
    return process.stdout


def private(path, data):
    with path.open("xb") as output:
        output.write(data if isinstance(data, bytes) else json.dumps(data).encode())


def stop(child):
    if child.poll() is None:
        child.terminate()
        try:
            child.wait(10)
        except subprocess.TimeoutExpired:
            child.kill()
            child.wait(5)


def launch(stack, args, ready, label):
    child = subprocess.Popen(
        args, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, cwd=ROOT
    )
    stack.callback(stop, child)
    started = threading.Event()

    def drain():
        for line in child.stdout:
            if ready in line:
                started.set()

    threading.Thread(target=drain, daemon=True).start()
    require(started.wait(30) and child.poll() is None, label + " not ready")
    return child


def run(args, root, stack):
    require(
        not args.profile.is_symlink()
        and stat.S_ISREG(args.profile.stat().st_mode)
        and not args.profile.stat().st_mode & 0o077,
        "Use a private Stripe CLI test profile",
    )
    profile = tomllib.loads(args.profile.read_text())["default"]
    key = profile.get("test_mode_api_key", "")
    require(
        re.fullmatch(r"rk(?:cs)?_test_[A-Za-z0-9]+", key) and not profile.get("live_mode_api_key"),
        "A dedicated restricted test-only profile is required",
    )
    require(not any(k.startswith("STRIPE_") for k in os.environ), "Remove ambient Stripe overrides")
    stripe = [args.stripe, "--config", args.profile]
    prices = json.loads(command([*stripe, "prices", "list", "--limit", "100"], "Price lookup"))
    pairs = {}
    for price in prices["data"]:
        require(price["livemode"] is False, "Not a sandbox")
        if price["active"] and price.get("recurring") and price["recurring"]["interval_count"] == 1:
            interval = price["recurring"]["interval"]
            require(interval not in pairs, "Use a dedicated two-price test catalog")
            pairs[interval] = price
    require(
        not prices["has_more"]
        and set(pairs) == {"month", "year"}
        and pairs["month"]["product"] == pairs["year"]["product"],
        "Unexpected test catalog",
    )
    listener = [*stripe, "listen", "--events", "invoice.paid"]
    signing = command([*listener, "--print-secret"], "Stripe forwarding handshake").decode().strip()
    require(re.fullmatch(r"whsec_[A-Za-z0-9_]+", signing), "Invalid forwarding session")
    with socket.create_server(("127.0.0.1", 0)) as probe:
        address = "127.0.0.1:" + str(probe.getsockname()[1])
    origin = "http://" + address
    config = root / "billing.json"
    private(
        config,
        {
            "origin": origin,
            "pricing": {
                "monthly": {"stripe_price": pairs["month"]["id"], "display": "Sandbox monthly"},
                "annual": {"stripe_price": pairs["year"]["id"], "display": "Sandbox annual"},
                "max_machines": 10,
                "checkout_label": "pilsner-test-"
                + "".join(secrets.choice(string.ascii_letters) for _ in range(8)),
            },
            "stripe": {"restricted_key": key, "webhook_secret": signing},
        },
    )
    org = "sandbox-" + secrets.token_hex(10)
    db = root / "billing.db"
    billing = [args.billing, "--db", db]
    account = json.loads(command([*billing, "create-account", org], "Create account"))
    access = account["access_key"]
    launch(
        stack,
        [*billing, "serve", "--listen", address, "--config", config],
        b"Serving private billing",
        "Private billing",
    )
    forwarder = launch(
        stack,
        [*listener, "--forward-to", origin + "/api/stripe/webhook"],
        b"Ready!",
        "Stripe CLI listener",
    )
    print("PASS: restricted two-price sandbox and signed forwarding session", flush=True)

    def api(path, payload=None, *, expected=200):
        request = urllib.request.Request(
            origin + "/api/" + path,
            data=None if payload is None else json.dumps(payload).encode(),
            headers={"Authorization": "Bearer " + access, "Content-Type": "application/json"},
        )
        try:
            response = urllib.request.urlopen(request, timeout=40)
        except urllib.error.HTTPError as error:
            response = error
        with response:
            require(response.status == expected, f"{path}: unexpected HTTP {response.status}")
            return json.load(response)

    def paid(quantity, previous=None):
        deadline = time.monotonic() + 95
        while time.monotonic() < deadline:
            require(forwarder.poll() is None, "Stripe listener exited")
            command([*billing, "reconcile", "--config", config], "Authenticated reconciliation")
            current = api("account")
            if current["paid_machines"] == quantity and current["purchased_invoice"] != previous:
                require(
                    current["has_subscription"] and not current["license_current"],
                    "Unexpected paid state",
                )
                return current["purchased_invoice"]
            time.sleep(1)
        raise RuntimeError("No matching signed invoice delivery within deadline")

    purchase = {"interval": "monthly", "quantity": 2}
    session = api("checkout", purchase)
    match = re.fullmatch(
        r"https://checkout\.stripe\.com/[A-Za-z0-9_-]+/pay/(cs_test_[A-Za-z0-9]+)(?:[?#].*)?",
        session["url"],
    )
    require(match, "Missing test session ID")

    def cleanup():
        current = json.loads(
            command([*stripe, "checkout", "sessions", "retrieve", match[1]], "Check sandbox session")
        )
        require(
            current["livemode"] is False and current["client_reference_id"] == org,
            "Refuse to change another Checkout",
        )
        if current["status"] == "open":
            command([*stripe, "checkout", "sessions", "expire", match[1]], "Expire abandoned checkout")
        elif current["status"] == "complete":
            sub = current["subscription"]
            result = json.loads(
                command([*stripe, "subscriptions", "retrieve", sub], "Sandbox subscription lookup")
            )
            require(
                result["livemode"] is False and result["metadata"]["pilsner_organization"] == org,
                "Refuse to change another subscription",
            )
            if not result["cancel_at_period_end"] and result["status"] == "active":
                end = json.loads(
                    command(
                        [*stripe, "subscriptions", "update", sub, "-d", "cancel_at_period_end=true"],
                        "Sandbox cancellation",
                    )
                )
                require(
                    end["cancel_at_period_end"] and end["livemode"] is False,
                    "Cancellation not scheduled",
                )
        else:
            require(current["status"] == "expired", "Unexpected Checkout status")

    stack.callback(cleanup)
    require(api("checkout", purchase) == session, "Checkout retry created a different session")
    api("account/license", expected=404)
    require(not api("account")["has_subscription"], "Unpaid checkout issued access")
    command(
        ["node", "commercial/billing/tests/stripe_checkout.mjs"],
        "Hosted sandbox form",
        data=json.dumps({"checkout": session["url"], "origin": origin}).encode(),
        timeout=190,
    )
    invoice = paid(2)
    print("PASS: hosted test purchase, idempotent retry and signed invoice delivery", flush=True)

    requests, replies = root / "requests", root / "replies"
    for directory in (requests, replies):
        directory.mkdir(mode=0o700)
    signing_key = Ed25519PrivateKey.generate()
    public = signing_key.public_key().public_bytes_raw().hex()
    private(root / "key", signing_key.private_bytes_raw().hex().encode())
    private(root / "handoff", secrets.token_hex(32).encode())
    private(root / "trust.json", {"sandbox": public})
    policy_key = Ed25519PrivateKey.generate().public_key().public_bytes_raw().hex()
    private(
        root / "management.json",
        {"license_keys": {"sandbox": public}, "policy_keys": {"policy": policy_key}},
    )
    worker = [sys.executable, "-B", ROOT / "scripts/fulfillment_worker.py"]
    payer = ["--billing", args.billing, "--db", db]
    handoff = ["--handoff-key-file", root / "handoff"]
    managers = [
        args.management,
        "--db",
        root / "enterprise.db",
        "--trust-file",
        root / "management.json",
        "install-license",
        org,
    ]

    def deliver(revision, quantity):
        for mode, params in [
            ("stage", [*payer, "--outbox", requests]),
            (
                "issue",
                [
                    "--inbox",
                    requests,
                    "--outbox",
                    replies,
                    "--issuer",
                    args.issuer,
                    "--ledger",
                    root / "issuer.db",
                    "--key-id",
                    "sandbox",
                    "--key-file",
                    root / "key",
                ],
            ),
            ("collect", [*payer, "--inbox", replies, "--trust-file", root / "trust.json"]),
        ]:
            report = json.loads(command([*worker, mode, *handoff, *params], mode))
            require(
                report["processed"] == 1 and not report["failed"],
                mode + " failed to transfer one invoice",
            )
        first = api("account/license")
        require(
            first == api("account/license") and api("account")["license_current"], "Redelivery mismatch"
        )
        path = root / f"license-{revision}.json"
        private(path, first)
        terms = json.loads(command([*managers, path], "Offline license activation"))
        require(
            terms["organization_id"] == org
            and terms["revision"] == revision
            and terms["max_machines"] == quantity
            and terms["expires_at"] == api("account")["paid_until"]
            and not terms["revoked"],
            "Activated terms disagree with the payment",
        )
        require(
            json.loads(command([*managers, path], "Offline activation retry")) == terms,
            "Retry changed the active license",
        )
        return path

    first_license = deliver(1, 2)
    require(api("quantity", {"quantity": 3})["status"] == "waiting_for_invoice", "Missing proration")
    updated = paid(3, invoice)
    require(updated != invoice, "Proration did not create a new receipt")
    deliver(2, 3)
    rejected = subprocess.run([*managers, first_license], capture_output=True, timeout=20)
    require(
        rejected.returncode != 0 and b"stale or conflicting revision" in rejected.stderr,
        "Offline management did not explicitly reject rollback",
    )
    print(
        "PASS: two capacity revisions, worker delivery, offline import, replay and rollback refusal",
        flush=True,
    )
    recovered = json.loads(command([*billing, "rotate-access-key", org], "Account recovery"))
    api("account", expected=401)
    access = recovered["access_key"]
    require(
        api("account")["paid_machines"] == 3 and api("account")["license_current"],
        "Recovered account lost entitlement",
    )
    print("PASS: rotated account access preserves license and invalidates the old key", flush=True)

    with sqlite3.connect(f"file:{db}?mode=ro", uri=True) as connection:
        sub, count = connection.execute(
            "SELECT subscription,(SELECT count(*) FROM receipts WHERE org=?) FROM accounts WHERE org=?",
            (org, org),
        ).fetchone()
    require(count == 2 and re.fullmatch("sub_[A-Za-z0-9]+", sub), "Unexpected receipt count")
    cleanup()
    end = json.loads(command([*stripe, "subscriptions", "retrieve", sub], "Confirm cancellation"))
    require(
        end["cancel_at_period_end"] and end["livemode"] is False and api("account")["license_current"],
        "Cancellation did not preserve the paid term",
    )
    print("PASS: confirmed cancellation at period end; no premature license loss", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("profile", "stripe", "billing", "issuer", "management"):
        parser.add_argument("--" + name, type=Path, required=True)
    options = parser.parse_args()
    os.umask(0o077)
    try:
        with tempfile.TemporaryDirectory(prefix="pilsner-stripe-") as directory, ExitStack() as stack:
            run(options, Path(directory), stack)
    except RuntimeError as error:
        sys.exit(str(error))
    except Exception as error:
        # No remote response, Checkout URL or bearer may enter evidence.
        sys.exit("Sandbox could not complete: " + type(error).__name__)
