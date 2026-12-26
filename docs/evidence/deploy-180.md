# Offline deployment rehearsal

The reference is the clean Paseo 0.21.3 checkout at commit
`78ce8ef31e010c3aaa8045b946b644d2a57e6db1`, in particular
`docs/release.md`, `scripts/changelog-utils.mjs`, and
`scripts/release-version-utils.mjs`. Its 16 changelog and release version
tests passed in the guarded offline slot before the local rehearsal.

`scripts/release_rehearsal.py` is a read-only tool. It resolves local
refs, emits a proposed release and reconcile branch, lists commits to
include or defer, and optionally checks and renders the approved
bilingual changelog against the prepared source. It can emit reconciled
files in JSON without writing them. It never creates a branch, moves a
tag, pushes, authenticates, or calls a publication service. Local
preparation evidence is tied to the exact prepared commit, and the
rehearsal cannot certify a production release. It has no soak gate.

| Local contract | What the test observed |
| --- | --- |
| Stable preparation, beta flow, and version decision | A stable minor starts at the captured main commit and leaves existing tags untouched. Beta 1 and beta 2 are prepared on their own branches. The second beta carries the approved patch and its cherry-pick origin, folds the earlier notes into a single entry, and omits unrelated commits. Stable promotion starts at the beta tag, and only the reviewed changelog changes. Stable hotfix begins at the selected stable tag. Patch/minor classification is a reviewed input; the tool does not choose a major version or grade product impact. |
| Separate preparation and publication, source selection, inventory, and main | The test advances main after source capture. The release still uses the pinned source, and a result from main cannot satisfy release branch CI. Git patch equivalence removes an already included patch from the inventory. Source validation rejects an unexpected first-parent commit and requires each cherry-pick to match an approved patch. |
| Reconcile main | A separate local reconcile branch applies both notes to current main. New work and the current dependency lock stay in place; main itself is unchanged. Repeating reconcile makes no further change. This checks changelog reconciliation; it does not regenerate an npm lockfile or create or merge a pull request. |
| Failed build recovery | The planner resolves the existing immutable release tag. npm retries remain on the existing tag; desktop retries use a target-specific retry ref; Docker retries are isolated. A new preparation cannot reuse a tagged version. No remote retry job ran. |
| Changelog policy, scope, and ownership | A dedicated commit changes exactly both language files and no product files. PR credits must belong to the range from the previous stable tag to the captured release source. Each beta replaces the series entry; promotion replaces its beta heading in both languages. |
| Changelog format, stable and beta headings, translations, highlights, order, and conciseness | Stable and beta entries parse only with strict version syntax and a valid date. Translations preserve the same exact heading, highlight and section order, bullet count, and links. The negative cases reject a bad date, stale translation, section disorder, duplicate attribution, and a trailing period. Notes keep highlights visible and place the detailed sections under the All changes disclosure. This is format and structure checking; factual wording and actual contributor identity still need review. |
| Stable desktop rollout | The unchanged desktop rollout, pacing, and service tests exercised the locally shipped updater policy using simulated time and feed state. A timing-sensitive restart case exceeded the default five seconds on the initial run; an isolated serial rerun with a 30-second test budget passed all 133 tests. No production manifest was stamped or released. |

The local Git suite passed six scenarios. It creates actual Git
repositories under the launcher's temporary directory; the only release
tags it creates belong to those disposable repositories. The
machine-readable row patch maps just the contracts exercised in this
rehearsal. It does not assert that a GitHub Actions job, dependency
signature audit, npm Trusted Publishing, AWS or Cloudflare deployment,
EAS, TestFlight, store review, release heartbeat, or GitHub notes
publication ran. The full manual publishing sequence, release notes
transport, deployment and completion checklists, ACP catalog update,
website release targeting, and the historical upstream changelog example
remain unqualified. A semantic pre-release review and editorial and
attribution review are still operator tasks.

Use the absolute Meshify launcher from this worktree with
`PILSNER_OFFLINE=1` and slot `wire180`. The commands executed inside
the launcher were:

```bash
base=/srv/meshify/.meshify-work/build/pilsner
python3 -B scripts/release_rehearsal_test.py
cd "$base/upstream/paseo"
test "$(git rev-parse HEAD)" = 78ce8ef31e010c3aaa8045b946b644d2a57e6db1
node --test scripts/changelog-utils.test.mjs scripts/release-version-utils.test.mjs
```

The desktop run used the existing SSD workspace dependencies and ran
from `apps/workspace/packages/desktop`:

```bash
node /srv/meshify/.meshify-work/projects/pilsner/apps/workspace/node_modules/vitest/vitest.mjs \
  run --maxWorkers=1 --testTimeout=30000 src/features/app-update-rollout.test.ts \
  src/features/app-update-pacing.test.ts src/features/app-update-service.test.ts
```

The logs are `deploy-180-tests.log`, `deploy-180-upstream.log`, and
`deploy-180-rollout-retry.log` in the SSD evidence directory. The
active workflows, manifests and package verifier were untouched.
