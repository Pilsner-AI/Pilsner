import re
import unittest
from pathlib import Path
from route import PRIVATE, everything, select


class Routing(unittest.TestCase):
    def test_push_adapter_and_delivery_journeys_run_in_core(self):
        for path in ("tools/mobile-push-adapter/src/service.rs", "tools/mobile-push-adapter/Cargo.lock",
                     "tests/mobile_push_adapter_journey.py", "tests/mobile_push_fcm_journey.py"):
            with self.subTest(path=path):
                selected = select([path])
                self.assertTrue(selected["core"] and selected["export"])
                self.assertFalse(selected["web"] or selected["private"])

    def test_core_changes_check_public_and_dependent_managed_host(self):
        self.assertEqual(select(["crates/daemon/src/lib.rs"]), {
            "core": True, "web": True, "export": True, "packages": False,
            "billing_web": False, "enterprise_web": False, "private": ["managed-host"],
        })

    def test_billing_site_does_not_rebuild_expo(self):
        result = select(["commercial/site/site.js", "commercial/billing/Cargo.lock"])
        self.assertTrue(result["billing_web"])
        self.assertFalse(result["web"])
        self.assertEqual(result["private"], ["billing"])

    def test_issuer_changes_exercise_offline_fulfillment(self):
        for path in ("commercial/issuer/src/main.rs", "scripts/fulfillment_worker.py"):
            with self.subTest(path=path):
                result = select([path])
                self.assertEqual(result["private"], ["issuer", "billing"])
                self.assertFalse(result["billing_web"])

    def test_public_release_catalog_runs_static_browser_checks(self):
        for path in ("scripts/public_downloads.py", "scripts/public_downloads_test.py"):
            result = select([path])
            self.assertTrue(result["billing_web"])
            self.assertFalse(result["web"] or result["private"])

    def test_node_journeys_run_in_the_node_enabled_job(self):
        scripts = Path(__file__).resolve().parent
        for name in ("index", "project_suggestions", "project_suggestions_claude", "project_clone", "sdk_hosts",
                     "sdk_paired_send", "paired_route_wire"):
            path = f"tests/{name}_journey.py"
            with self.subTest(path=path):
                self.assertTrue(select([path])["web"])
                self.assertIn(path, (scripts / "web.sh").read_text())
                self.assertNotIn(path, (scripts / "rust.sh").read_text())

    def test_rust_compiler_matches_build_and_deployment_images(self):
        root = Path(__file__).resolve().parents[2]
        pin = (root / "rust-toolchain.toml").read_text()
        versions = re.findall(r'^channel = "(\d+\.\d+\.\d+)"$', pin, re.M)
        self.assertEqual(len(versions), 1)
        for name in (
            "scripts/ci/Dockerfile", "scripts/ci/Dockerfile.community",
            "scripts/ci/export.sh", "scripts/ci/rust.sh", "scripts/ci/web.sh",
            "deploy/community/Dockerfile", "deploy/enterprise/Dockerfile",
            "deploy/enterprise/Dockerfile.managed-host",
            ".github/workflows/dependency-submission.yml",
        ):
            pins = re.findall(
                r"(?:rust:|--toolchain |RUSTUP_TOOLCHAIN=|(?:cargo|rustc) \+)(\d+\.\d+\.\d+)",
                (root / name).read_text(),
            )
            self.assertEqual(set(pins), set(versions), name)

    def test_browser_and_public_export_use_the_pinned_node_release(self):
        root = Path(__file__).resolve().parents[2]
        version = (root / ".node-version").read_text().strip()
        self.assertRegex(version, r"^\d+\.\d+\.\d+$")
        for name in ("Dockerfile", "Dockerfile.community"):
            image = (root / "scripts" / "ci" / name).read_text()
            self.assertEqual(re.findall(r"^FROM node:(\S+) AS node$", image, re.M),
                             [f"{version}-bookworm"], name)

    def test_enterprise_library_checks_all_dependent_private_workspaces(self):
        self.assertEqual(select(["enterprise/src/lib.rs"])["private"], list(PRIVATE))

    def test_console_changes_check_the_real_server_without_rebuilding_expo(self):
        for path in ("enterprise/web/app.js", "enterprise/src/http.rs",
                     "enterprise/tests/fleet_console_live.mjs", "enterprise/Cargo.lock"):
            result = select([path])
            self.assertTrue(result["enterprise_web"])
            self.assertFalse(result["web"] or result["billing_web"])

    def test_docker_copy_inputs_trigger_rebuild(self):
        self.assertTrue(select(["NOTICE"])["packages"])
        self.assertTrue(select(["deploy/community/Dockerfile"])["export"])

    def test_infrastructure_and_unknown_changes_run_everything(self):
        for path in ("scripts/ci/rust.sh", ".github/workflows/ci.yml", "Cargo.lock", "new-root"):
            self.assertEqual(select([path]), everything(), path)


if __name__ == "__main__":
    unittest.main()
