#!/usr/bin/env python3
"""Exercise release preparation in disposable Git repositories, without publishing."""
from datetime import date
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from release_rehearsal import (
    CHANGELOGS, CHECKS, Entry, Refusal, Version, commit, entries, git, inventory, plan,
    reconcile, rehearsal_gates, release_notes, retry_plan, sync_entry, validate_pair,
)


ORIGINAL = "# Changelog\n\n## 1.4.2 - 2026-12-01\n\nA previous release.\n"
ZH = ("# Changelog\n\n## 1.4.2 - 2026-12-01\n\n"
      "\u53d1\u5e03\u8bb0\u5f55\u3002\n")
LINK = ("([#314](https://github.com/Pilsner-AI/Pilsner/pull/314) "
        "by [@fixture](https://github.com/fixture))")
ENGLISH = "- Restore draft files\n\n### Added\n\n- Restore draft files across restarts " + LINK
CHINESE = ("- \u6062\u590d\u8349\u7a3f\u6587\u4ef6\n\n### \u65b0\u589e\n\n"
           "- \u91cd\u542f\u540e\u6062\u590d\u8349\u7a3f\u6587\u4ef6 " + LINK)
DAY = date(2026, 12, 26)


class ReleaseScenario(unittest.TestCase):
    def test_preserve_ordered_notes_for_one_beta_series(self):
        latest = "## 1.5.0-beta.10 - 2026-12-31\n\n- Newest\n"
        previous = "## 1.5.0-beta.9 - 2026-12-30\n\n- Previous\n"
        self.assertEqual([str(item.version) for item in entries(latest + previous)],
                         ["1.5.0-beta.10", "1.5.0-beta.9"])
        for invalid in (previous + latest, latest + latest,
                        latest + previous.replace("1.5.0-", "1.4.0-")):
            with self.assertRaises(Refusal):
                entries(invalid)

    def setUp(self):
        self.directory = tempfile.TemporaryDirectory(prefix="pilsner-release-rehearsal-")
        self.addCleanup(self.directory.cleanup)
        self.repo = Path(self.directory.name)
        self.run_git("init", "-q", "--initial-branch=main")
        for name, value in [
            ("user.name", "Release Fixture"), ("user.email", "release@example.invalid"),
            ("commit.gpgSign", "false"), ("tag.gpgSign", "false"),
        ]:
            self.run_git("config", "--local", name, value)
        self.stable = self.save("last stable", {
            "product.txt": "stable\n",
            "dependencies.lock": "dependency A v1\n",
            CHANGELOGS[0]: ORIGINAL,
            CHANGELOGS[1]: ZH,
        })
        self.run_git("tag", "v1.4.2")
        self.feature = self.save("Restore draft files (#314)", {"product.txt": "new drafts\n"})
        self.fix = self.save("Restore metadata (#315)", {"fix.txt": "metadata\n"})
        self.unrelated = self.save("Unrelated command center (#316)", {"unreleased.txt": "beta excludes this\n"})

    def run_git(self, *args):
        return git(self.repo, *args)

    def save(self, subject, files):
        for name, content in files.items():
            (self.repo / name).write_text(content, encoding="utf-8")
        self.run_git("add", "--", *files)
        self.run_git("commit", "-qm", subject)
        return commit(self.repo, "HEAD")

    def prepare(self, details, *, main_changelog=None):
        self.run_git("switch", "-qc", details["releaseBranch"], details["base"])
        for item in details["include"]:
            self.run_git("cherry-pick", "-x", item["commit"])
        source = commit(self.repo, "HEAD")
        version = Version.parse(details["version"])
        releases = Entry(version, DAY, ENGLISH), Entry(version, DAY, CHINESE)
        changelogs = {
            path: sync_entry(entry, self.run_git("show", f"{source}:{path}"))
            for path, entry in zip(CHANGELOGS, releases, strict=True)
        }
        if main_changelog:
            changelogs.update(main_changelog)
        prepared = self.save("Write reviewed changelog", changelogs)
        return source, prepared

    def invoke_plan(self, *args):
        return subprocess.run(
            [sys.executable, "-B", str(Path(__file__).with_name("release_rehearsal.py")),
             str(self.repo), *args], capture_output=True, text=True, check=True, timeout=15,
        )

    def test_direct_stable_freezes_source_and_separates_preparation(self):
        reply = self.invoke_plan("stable", "--previous", "1.4.2", "--impact", "minor")
        details = json.loads(reply.stdout)
        self.assertEqual(details["version"], "1.5.0")
        self.assertEqual(details["base"], self.unrelated)
        self.assertFalse(details["publishingEnabled"])
        self.assertEqual(self.run_git("branch", "--show-current"), "main")
        advanced = self.save("Work merges while release prepares", {"later.txt": "later\n"})
        source, prepared = self.prepare(details)
        self.assertEqual(source, details["base"])
        self.assertNotIn("later.txt", self.run_git("ls-tree", "-r", "--name-only", prepared))
        self.assertEqual(commit(self.repo, "main"), advanced)
        english, chinese, body = release_notes(self.repo, details, source, prepared)
        self.assertEqual(english.heading, chinese.heading)
        self.assertEqual(english.heading, "## 1.5.0 - 2026-12-26")
        self.assertTrue(body.startswith("- Restore draft files"))
        self.assertIn("<summary>All changes</summary>", body)
        self.assertIn(LINK, body)
        self.assertEqual(self.run_git("tag", "--list"), "v1.4.2")
        checks = {name: {"commit": prepared, "status": "pass"} for name in CHECKS}
        checks["release-branch-ci"]["commit"] = advanced
        self.assertEqual(rehearsal_gates("stable", prepared, checks)["missing"], ["release-branch-ci"])
        checks["release-branch-ci"]["commit"] = prepared
        ready = rehearsal_gates("stable", prepared, checks)
        self.assertTrue(ready["preparationComplete"])
        self.assertFalse(ready["productionQualified"])
        self.assertFalse(ready["publishingEnabled"])

    def test_followup_beta_uses_approved_patches_and_promotion_keeps_source(self):
        first = plan(self.repo, "beta", "1.4.2", self.feature, "minor")
        self.assertEqual(first["version"], "1.5.0-beta.1")
        _, beta1 = self.prepare(first)
        self.run_git("tag", "v1.5.0-beta.1")
        follow = plan(self.repo, "next-beta", "1.4.2", "main", "minor",
                      base_version="1.5.0-beta.1", approved=[self.fix])
        self.assertEqual(follow["version"], "1.5.0-beta.2")
        self.assertEqual(follow["base"], beta1)
        self.assertEqual([item["commit"] for item in follow["defer"]], [self.unrelated])
        source, beta2 = self.prepare(follow)
        self.assertIn(f"cherry picked from commit {self.fix}", self.run_git("show", "-s", "--format=%B", source))
        self.assertEqual(self.run_git("show", f"{source}:fix.txt"), "metadata")
        self.assertNotIn("unreleased.txt", self.run_git("ls-tree", "-r", "--name-only", beta2))
        en, zh, _ = release_notes(self.repo, follow, source, beta2)
        self.assertEqual(en.heading, "## 1.5.0-beta.2 - 2026-12-26")
        self.assertEqual(zh.heading, en.heading)
        for path in CHANGELOGS:
            self.assertNotIn("beta.1", self.run_git("show", f"{beta2}:{path}"))
        self.run_git("tag", "v1.5.0-beta.2")
        self.assertEqual([r["commit"] for r in inventory(self.repo, beta2, self.unrelated)], [self.unrelated])
        with self.assertRaisesRegex(Refusal, "new beta"):
            plan(self.repo, "promote", "1.4.2", "main", "minor",
                 base_version="1.5.0-beta.2", approved=[self.unrelated])
        promote = plan(self.repo, "promote", "1.4.2", "main", "minor", base_version="1.5.0-beta.2")
        release_source, stable = self.prepare(promote)
        self.assertEqual(release_source, beta2)
        self.assertEqual(set(self.run_git("diff", "--name-only", f"{beta2}..{stable}").splitlines()),
                         set(CHANGELOGS))
        self.assertEqual(release_notes(self.repo, promote, release_source, stable)[0].heading,
                         "## 1.5.0 - 2026-12-26")

    def test_reconcile_copies_only_release_notes_and_never_changes_main(self):
        first = plan(self.repo, "beta", "1.4.2", self.feature, "minor")
        source, prepared = self.prepare(first)
        en, zh, _ = release_notes(self.repo, first, source, prepared)
        result = reconcile(self.repo, [en, zh], self.unrelated)
        self.run_git("switch", "-qc", first["reconcileBranch"], self.unrelated)
        reconciled = self.save("Review release notes for main", result)
        self.assertEqual(self.run_git("show", f"{reconciled}:unreleased.txt"), "beta excludes this")
        self.assertEqual(self.run_git("show", f"{reconciled}:dependencies.lock"), "dependency A v1")
        self.assertEqual(commit(self.repo, "main"), self.unrelated)
        self.assertEqual(result, reconcile(self.repo, [en, zh], reconciled))
        self.assertEqual([str(e.version) for e in entries(result[CHANGELOGS[0]])], ["1.5.0-beta.1", "1.4.2"])

    def test_hotfix_starts_from_stable_and_retry_never_rewrites_a_release_tag(self):
        detail = plan(self.repo, "hotfix", "1.4.2", "main", "patch",
                      base_version="1.4.2", approved=[self.fix])
        self.assertEqual(detail["version"], "1.4.3")
        source, prepared = self.prepare(detail)
        self.assertEqual(self.run_git("show", f"{source}:product.txt"), "stable")
        self.assertEqual(self.run_git("show", f"{source}:fix.txt"), "metadata")
        self.run_git("tag", "v1.4.3")
        self.assertEqual(retry_plan(self.repo, "1.4.3", "npm")["commit"], prepared)
        self.assertEqual(retry_plan(self.repo, "1.4.3", "desktop-linux")["ref"], "desktop-linux-v1.4.3")
        self.assertEqual(retry_plan(self.repo, "1.4.3", "docker")["action"], "rerun-docker-only")
        with self.assertRaisesRegex(Refusal, "immutable tag"):
            plan(self.repo, "stable", "1.4.2", "main", "patch")
        self.assertEqual(commit(self.repo, "refs/tags/v1.4.3"), prepared)

    def test_changelog_rejects_scope_errors_and_bundled_product_edits(self):
        detail = plan(self.repo, "stable", "1.4.2", self.feature, "patch")
        source, prepared = self.prepare(detail)
        self.run_git("switch", "-qc", "wrong-scope", source)
        wrong_scope = self.save("Notes with an unrelated PR", {
            path: self.run_git("show", f"{prepared}:{path}").replace("314", "916")
            for path in CHANGELOGS
        })
        with self.assertRaisesRegex(Refusal, "outside"):
            release_notes(self.repo, detail, source, wrong_scope)
        self.run_git("switch", "-qc", "mixed-commit", source)
        bad = self.save("Change both docs and a product file", {
            path: self.run_git("show", f"{wrong_scope}:{path}") + "\nchanged\n" for path in CHANGELOGS
        } | {"product.txt": "unreviewed"})
        with self.assertRaisesRegex(Refusal, "no product files"):
            release_notes(self.repo, detail, source, bad)
        with self.assertRaisesRegex(Refusal, "captured base"):
            release_notes(self.repo, detail, self.unrelated, bad)
        self.assertEqual(source, self.feature)

    def test_headings_translation_order_conciseness_and_attribution(self):
        active = Version.parse("1.5.0-beta.2")
        english = Entry(active, DAY, ENGLISH).markdown()
        chinese = Entry(active, DAY, CHINESE).markdown()
        validate_pair(english, chinese, active, [314, "314"])
        for malformed in ["v1.5.0-beta.2", "1.5.0-beta.02", "1.5.0-beta.2 extra"]:
            with self.assertRaisesRegex(Refusal, "heading"):
                entries(english.replace(str(active), malformed))
        with self.assertRaisesRegex(Refusal, "date"):
            entries(english.replace(str(DAY), "2026-02-30"))
        with self.assertRaisesRegex(Refusal, "exact version and date"):
            validate_pair(english, chinese.replace(str(DAY), "2026-12-25"), active)
        with self.assertRaisesRegex(Refusal, "sections must follow"):
            validate_pair(english + "\n### Breaking\n\n- Extra\n", chinese, active)
        with self.assertRaisesRegex(Refusal, "final period"):
            validate_pair(english.replace("- Restore draft files\n", "- Restore draft files.\n"), chinese, active)
        with self.assertRaisesRegex(Refusal, "PR once"):
            validate_pair(english + "\n- Duplicate " + LINK + "\n", chinese, active)
        with self.assertRaisesRegex(Refusal, "link text"):
            validate_pair(english.replace("[#314]", "[#999]"), chinese, active)


if __name__ == "__main__":
    unittest.main(verbosity=2)
