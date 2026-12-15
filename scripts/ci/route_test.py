import unittest
from route import PRIVATE, everything, select


class Routing(unittest.TestCase):
    def test_core_changes_check_public_and_dependent_managed_host(self):
        self.assertEqual(select(["crates/daemon/src/lib.rs"]), {
            "core": True, "web": True, "export": True, "packages": False,
            "billing_web": False, "private": ["managed-host"],
        })

    def test_billing_site_does_not_rebuild_expo(self):
        result = select(["commercial/site/site.js", "commercial/billing/Cargo.lock"])
        self.assertTrue(result["billing_web"])
        self.assertFalse(result["web"])
        self.assertEqual(result["private"], ["billing"])

    def test_issuer_changes_exercise_offline_fulfillment(self):
        result = select(["commercial/issuer/src/main.rs"])
        self.assertEqual(result["private"], ["issuer", "billing"])
        self.assertFalse(result["billing_web"])

    def test_index_journey_requires_the_node_enabled_job(self):
        self.assertTrue(select(["tests/index_journey.py"])["web"])

    def test_enterprise_library_checks_all_dependent_private_workspaces(self):
        self.assertEqual(select(["enterprise/src/lib.rs"])["private"], list(PRIVATE))

    def test_docker_copy_inputs_trigger_rebuild(self):
        self.assertTrue(select(["NOTICE"])["packages"])
        self.assertTrue(select(["deploy/community/Dockerfile"])["export"])

    def test_infrastructure_and_unknown_changes_run_everything(self):
        for path in ("scripts/ci/rust.sh", ".github/workflows/ci.yml", "Cargo.lock", "new-root"):
            self.assertEqual(select([path]), everything(), path)


if __name__ == "__main__":
    unittest.main()
