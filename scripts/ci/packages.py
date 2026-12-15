#!/usr/bin/env python3
"""Validate release inputs and boot disposable images with no external network."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import secrets
import subprocess
import tarfile
import tempfile
import time
import uuid


ROOT = Path(__file__).resolve().parents[2]
RUST_INPUTS = ("Cargo.toml", "Cargo.lock", "rust-toolchain.toml", "LICENSE", "LICENSE-APACHE", "NOTICE")
COMPOSE = [
    "deploy/community/compose.yaml", "deploy/community/compose.postgres.yaml",
    "deploy/community/compose.web.yaml", "deploy/enterprise/compose.yaml",
    "deploy/enterprise/compose.sso.yaml", "deploy/enterprise/compose.managed-host.yaml",
]


def docker(*args, **options):
    return subprocess.run(["docker", *map(str, args)], cwd=ROOT, check=True, **options)


def validate():
    files = [value for compose in COMPOSE for value in ("-f", compose)]
    docker("compose", *files, "--profile", "host", "--profile", "managed-host", "config", "--quiet")
    chart = (ROOT / "deploy/helm/pilsner").resolve()
    helm = ("run", "--rm", "--network", "none", "-v", f"{chart}:/chart:ro", "alpine/helm:3.19.5")
    docker(*helm, "lint", "/chart", "--strict")
    docker(*helm, "template", "fixture", "/chart", stdout=subprocess.DEVNULL)
    docker(*helm, "template", "fixture", "/chart", "--set",
           "hub.storage.mode=postgres,management.ssoKey=sso.json,management.hookTrustKey=hook.json,"
           "hub.ingress.enabled=true,hub.ingress.host=hub.example.invalid,hub.ingress.tlsSecret=fixture-tls",
           stdout=subprocess.DEVNULL)


def archive(path, paths):
    path.mkdir()
    with tempfile.TemporaryFile() as tar:
        subprocess.run(["git", "archive", "HEAD", "--", *paths], cwd=ROOT, stdout=tar, check=True)
        tar.seek(0)
        with tarfile.open(fileobj=tar) as stream:
            stream.extractall(path, filter="data")


def smoke(image, port, path, expected, *, mounts=(), env=(), command=(), executables=()):
    name = "pilsner-ci-" + uuid.uuid4().hex
    docker("run", "--rm", "-d", "--name", name, "--network", "none", "--read-only",
           "--cap-drop", "ALL", "--security-opt", "no-new-privileges",
           "--tmpfs", "/var/lib/pilsner:rw,nosuid,nodev,mode=0700,uid=10001,gid=10001",
           "--tmpfs", "/tmp:rw,nosuid,nodev,noexec,size=16m", *mounts, *env, image, *command,
           stdout=subprocess.DEVNULL)
    try:
        for _ in range(30):
            response = subprocess.run(["docker", "exec", name, "curl", "-fsS", "--max-time", "2",
                                       f"http://127.0.0.1:{port}/{path}"], capture_output=True)
            if response.returncode == 0:
                assert expected in response.stdout
                assert docker("exec", name, "id", "-u", capture_output=True).stdout.strip() == b"10001"
                for binary in executables:
                    docker("exec", name, "test", "-x", "/usr/local/bin/" + binary)
                print(f"Smoke passed for {image}", flush=True)
                return
            time.sleep(0.25)
        docker("logs", name)
        raise RuntimeError(f"unhealthy Docker fixture: {image}")
    finally:
        subprocess.run(["docker", "stop", "--time", "5", name], stdout=subprocess.DEVNULL)


def images(root):
    public = root / "public"
    enterprise = root / "private"
    subprocess.run(["python3", "scripts/community.py", public], cwd=ROOT, check=True)
    archive(enterprise, (*RUST_INPUTS, "crates", "enterprise", "enterprise-host", "deploy/enterprise"))
    build_env = dict(os.environ)
    if subprocess.run(["docker", "buildx", "version"], capture_output=True).returncode != 0:
        build_env["DOCKER_BUILDKIT"] = "0"
    prefix = "pilsner-ci-deploy-" + uuid.uuid4().hex
    tags = {}

    def build(kind, tree, file, target):
        image = f"{prefix}:{kind}"
        tags[kind] = image
        docker("build", "--network", "host", "--target", target, "-f", tree / file, "-t", image, tree, env=build_env)
        return image

    def config(directory, name, value):
        file = directory / name
        file.write_text(json.dumps(value))
        file.chmod(0o444)
        return file

    try:
        settings = root / "fixture"
        settings.mkdir(mode=0o755)
        raw = secrets.token_urlsafe(36)
        token = settings / "bootstrap-token"
        token.write_text(raw)
        token.chmod(0o444)
        hub = build("hub", public, "deploy/community/Dockerfile", "hub")
        smoke(hub, 7880, "healthz", b'"status":"ok"',
              mounts=("-v", f"{token}:/run/pilsner/token:ro"),
              env=("-e", "PILSNER_HUB_BOOTSTRAP_TOKEN_FILE=/run/pilsner/token"))
        host = build("host", public, "deploy/community/Dockerfile", "host")
        smoke(host, 7878, "healthz", b'"status":"ok"', executables=("pilsner-terminal-worker",))
        relay = build("relay", public, "deploy/community/Dockerfile", "relay")
        smoke(relay, 4000, "readyz", b"ok")

        # Public Ed25519 key from RFC 8032 test 1; no private signing material.
        public_key = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
        trust = {"license_keys": {"fixture": public_key}, "policy_keys": {"fixture": public_key}}
        config(settings, "trust.json", trust)
        config(settings, "credentials.json", [{
            "organization_id": "fixture", "role": "administrator",
            "token_sha256": hashlib.sha256(raw.encode()).hexdigest(),
        }])
        config(settings, "sso.json", [])
        management = build("management", enterprise, "deploy/enterprise/Dockerfile", "management")
        smoke(management, 8891, "console", b"Fleet ledger",
              mounts=("-v", f"{settings}:/run/pilsner:ro"),
              env=("-e", "PILSNER_MANAGEMENT_SSO_FILE=/run/pilsner/sso.json"))
        binding = config(settings, "deployment.json", {
            **trust, "organization": "fixture", "machine": "fixture-node", "local_subject": "fixture-owner",
            "database": "/var/lib/pilsner/management.sqlite",
        })
        managed = build("managed", enterprise, "deploy/enterprise/Dockerfile.managed-host", "managed-host")
        smoke(managed, 7878, "healthz", b'"status":"ok"',
              mounts=("-v", f"{binding}:/run/pilsner/deployment.json:ro"),
              command=("sh", "-ec", "touch /var/lib/pilsner/management.sqlite; "
                       "exec pilsner-managed-host --home /var/lib/pilsner --deployment /run/pilsner/deployment.json"),
              executables=("pilsner-managed-host", "pilsner-terminal-worker", "pilsner"))
    finally:
        if tags:
            subprocess.run(["docker", "image", "rm", *tags.values()], capture_output=True)


if __name__ == "__main__":
    subprocess.run(["python3", "-B", str(ROOT / "scripts/ci/check_storage.py")], check=True)
    if "PILSNER_CONTAINER_TMP" in os.environ:
        tempfile.tempdir = os.environ["PILSNER_CONTAINER_TMP"]
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--validate-only", action="store_true")
    options = parser.parse_args()
    validate()
    if not options.validate_only:
        with tempfile.TemporaryDirectory(prefix="pilsner-ci-packages-") as directory:
            images(Path(directory))
