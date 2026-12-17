#!/usr/bin/env python3
"""Validate release inputs and boot disposable images with no external network."""
import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import re
import secrets
import subprocess
import sys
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


def docker(*args, check=True, **options):
    return subprocess.run(["docker", *map(str, args)], cwd=ROOT, check=check, **options)


LEGACY_BUILD_TAIL = 8192
MISSING_INTERMEDIATE = re.compile(
    rb'(?:Error response from daemon: )?(?:'
    rb'NotFound: content digest sha256:[0-9a-f]{64}: not found'
    rb'|unable to find image "sha256:[0-9a-f]{64}")'
)


def legacy_build(args, env):
    """Forward diagnostics live and keep only enough for a final error line."""
    command = ["docker", *map(str, args)]
    tail = bytearray()
    clipped = False
    with subprocess.Popen(command, cwd=ROOT, env=env, stderr=subprocess.PIPE) as process:
        while block := process.stderr.read1(LEGACY_BUILD_TAIL):
            stream = getattr(sys.stderr, "buffer", None)
            if stream is None:
                sys.stderr.write(block.decode("utf-8", errors="replace"))
                sys.stderr.flush()
            else:
                stream.write(block)
                stream.flush()
            tail.extend(block)
            if len(tail) > LEGACY_BUILD_TAIL:
                clipped = True
                del tail[:-LEGACY_BUILD_TAIL]
        status = process.wait()
    if status == 0:
        return
    original = subprocess.CalledProcessError(status, command)
    # A retained partial line cannot qualify. An earlier matching line may
    # have come from build output rather than the final daemon failure.
    complete = tail.partition(b"\n")[2] if clipped else tail
    final_line = complete.rstrip(b" \t\r\n").rpartition(b"\n")[2].strip(b" \t\r")
    if status < 0 or not MISSING_INTERMEDIATE.fullmatch(final_line):
        raise original
    print("Legacy Docker lost an intermediate image; rebuilding once without cache.",
          file=sys.stderr, flush=True)
    try:
        docker("build", "--no-cache", *args[1:], env=env)
    except (subprocess.CalledProcessError, OSError) as retry:
        raise retry from original


def build_image(tree, file, target, image, env):
    args = ("build", "--network", "host", "--target", target, "-f", tree / file, "-t", image, tree)
    if env.get("DOCKER_BUILDKIT") == "0":
        legacy_build(args, env)
    else:
        docker(*args, env=env)


def validate():
    files = [value for compose in COMPOSE for value in ("-f", compose)]
    docker("compose", *files, "--profile", "host", "--profile", "managed-host", "config", "--quiet")
    image = "alpine/helm:3.19.5"
    chart = subprocess.check_output(["git", "archive", "HEAD:deploy/helm/pilsner"], cwd=ROOT)
    volume = docker("volume", "create", text=True, capture_output=True).stdout.strip()
    mount = f"type=volume,source={volume},target=/chart,volume-nocopy"
    try:
        docker("run", "--rm", "--network", "none", "-i", "--mount", mount,
               "--entrypoint", "/bin/tar", image, "-xf", "-", "-C", "/chart", input=chart)
        helm = ("run", "--rm", "--network", "none", "--mount", mount + ",readonly", image)
        docker(*helm, "lint", "/chart", "--strict")
        docker(*helm, "template", "fixture", "/chart", stdout=subprocess.DEVNULL)
        docker(*helm, "template", "fixture", "/chart", "--set",
               "hub.storage.mode=postgres,management.ssoKey=sso.json,management.hookTrustKey=hook.json,"
               "hub.ingress.enabled=true,hub.ingress.host=hub.example.invalid,hub.ingress.tlsSecret=fixture-tls",
               stdout=subprocess.DEVNULL)
    finally:
        docker("volume", "rm", volume, stdout=subprocess.DEVNULL)


def archive(path, paths):
    path.mkdir()
    with tempfile.TemporaryFile() as tar:
        subprocess.run(["git", "archive", "HEAD", "--", *paths], cwd=ROOT, stdout=tar, check=True)
        tar.seek(0)
        with tarfile.open(fileobj=tar) as stream:
            stream.extractall(path, filter="data")


def fixture_archive(files):
    content = io.BytesIO()
    with tarfile.open(fileobj=content, mode="w") as archive:
        for file in files:
            archive.add(file, arcname=file.name, recursive=False)
    return content.getvalue()


def report_logs(name, secrets_to_redact):
    result = docker("logs", "--tail", "100", name, check=False, capture_output=True)
    if result.returncode != 0:
        print("Docker could not collect smoke container logs", file=sys.stderr)
        return
    for stream in (result.stdout, result.stderr):
        output = stream.decode(errors="replace")
        for secret in secrets_to_redact:
            output = output.replace(secret, "[redacted]")
        if output:
            print(output, end="" if output.endswith("\n") else "\n", file=sys.stderr)


def smoke(image, port, path, expected, *, files=(), env=(), command=(), executables=(), redact=()):
    name = "pilsner-ci-" + uuid.uuid4().hex
    volume = name + "-fixtures"
    mount = f"type=volume,src={volume},dst=/run/pilsner,volume-nocopy"
    volume_created = container_created = False
    isolation = ("--network", "none", "--read-only", "--cap-drop", "ALL",
                 "--security-opt", "no-new-privileges")
    try:
        mounts = ()
        if files:
            # The Docker daemon cannot bind paths from the runner's private temporary directory.
            docker("volume", "create", volume, stdout=subprocess.DEVNULL)
            volume_created = True
            docker("run", "--rm", "-i", *isolation, "--user", "0:0", "--mount", mount,
                   "--entrypoint", "/bin/tar", image, "-x", "--no-same-owner",
                   "-f", "-", "-C", "/run/pilsner", input=fixture_archive(files))
            mounts = ("--mount", mount + ",readonly")
        docker("create", "--name", name, "--log-driver", "local", *isolation,
               "--tmpfs", "/var/lib/pilsner:rw,nosuid,nodev,mode=0700,uid=10001,gid=10001",
               "--tmpfs", "/tmp:rw,nosuid,nodev,noexec,size=16m", *mounts, *env, image, *command,
               stdout=subprocess.DEVNULL)
        container_created = True
        docker("start", name, stdout=subprocess.DEVNULL)
        for _ in range(30):
            response = docker("exec", name, "curl", "-fsS", "--max-time", "2",
                              f"http://127.0.0.1:{port}/{path}", check=False, capture_output=True)
            if response.returncode == 0:
                if expected not in response.stdout:
                    raise RuntimeError(f"unexpected health response from Docker fixture: {image}")
                if docker("exec", name, "id", "-u", capture_output=True).stdout.strip() != b"10001":
                    raise RuntimeError(f"Docker fixture did not run as UID 10001: {image}")
                for binary in executables:
                    docker("exec", name, "test", "-x", "/usr/local/bin/" + binary)
                print(f"Smoke passed for {image}", flush=True)
                return
            status = docker("inspect", "--format", "{{.State.Status}} {{.State.ExitCode}}",
                            name, check=False, capture_output=True)
            state = status.stdout.decode(errors="replace").strip()
            if status.returncode == 0 and state.startswith(("exited ", "dead ")):
                raise RuntimeError(f"Docker fixture {state} before becoming healthy: {image}")
            time.sleep(0.25)
        raise RuntimeError(f"unhealthy Docker fixture: {image}")
    except (subprocess.CalledProcessError, RuntimeError):
        if container_created:
            report_logs(name, redact)
        raise
    finally:
        if container_created:
            docker("rm", "-f", name, check=False, stdout=subprocess.DEVNULL)
        if volume_created:
            docker("volume", "rm", volume, check=False, stdout=subprocess.DEVNULL)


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
        build_image(tree, file, target, image, build_env)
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
        token = settings / "token"
        token.write_text(raw)
        token.chmod(0o444)
        hub = build("hub", public, "deploy/community/Dockerfile", "hub")
        smoke(hub, 7880, "healthz", b'"status":"ok"',
              files=(token,), redact=(raw,),
              env=("-e", "PILSNER_HUB_BOOTSTRAP_TOKEN_FILE=/run/pilsner/token"))
        host = build("host", public, "deploy/community/Dockerfile", "host")
        smoke(host, 7878, "healthz", b'"status":"ok"', executables=("pilsner-terminal-worker",))
        relay = build("relay", public, "deploy/community/Dockerfile", "relay")
        smoke(relay, 4000, "readyz", b"ok")

        # Public Ed25519 key from RFC 8032 test 1; no private signing material.
        public_key = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
        trust = {"license_keys": {"fixture": public_key}, "policy_keys": {"fixture": public_key}}
        trust_file = config(settings, "trust.json", trust)
        credentials = config(settings, "credentials.json", [{
            "organization_id": "fixture", "role": "administrator",
            "token_sha256": hashlib.sha256(raw.encode()).hexdigest(),
        }])
        sso = config(settings, "sso.json", [])
        management = build("management", enterprise, "deploy/enterprise/Dockerfile", "management")
        smoke(management, 8891, "console", b"Fleet ledger",
              files=(trust_file, credentials, sso), redact=(raw,),
              env=("-e", "PILSNER_MANAGEMENT_SSO_FILE=/run/pilsner/sso.json"))
        binding = config(settings, "deployment.json", {
            **trust, "organization": "fixture", "machine": "fixture-node", "local_subject": "fixture-owner",
            "database": "/var/lib/pilsner/management.sqlite",
        })
        managed = build("managed", enterprise, "deploy/enterprise/Dockerfile.managed-host", "managed-host")
        smoke(managed, 7878, "healthz", b'"status":"ok"',
              files=(binding,), redact=(raw,),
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
