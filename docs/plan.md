# Pilsner implementation specification

Pilsner is an independent self-hosted environment for operating coding agents
on developer machines and execution hosts. An individual can work locally with
existing subscriptions without a Pilsner account, Hub, Enterprise or a cloud
service. The public baseline is the immutable set in upstream.md. The release
requires all applicable workflows, including all 20 built-in capabilities as
first-party code. Arbitrary plugin installation is outside the product.

## Authoritative records

| Record | Contract |
| --- | --- |
| decisions.md | Approved product, engineering and commercial boundaries |
| architecture.md, protocol.md, data-model.md | Component ownership, client/host boundaries, recovery and migrations |
| parity.md, parity.json | Stable per-capability IDs, original source, owner, test, state and evidence |
| progress.md, backlog.md | Verified milestones and remaining acceptance work |
| security.md, enterprise.md, licensing.md | Deployment trust, management and source boundaries |
| performance.md, recovery.md, release.md | Performance budgets, safe recovery and publication gates |

## Engineering requirements

Rust owns host execution, state, synchronization, protocol processing, search,
Git, services, policy and billing. React Native/Expo and Electron preserve the
existing workflows and own platform presentation. Share projections across
native Rust and WebAssembly. Provider-specific adapters expose bounded,
cancellable operations and advertise only verified capabilities. Heavy operations
must not block terminal traffic or other sessions. Keep the stable client usable
through disconnects, process crashes, provider failures and schema upgrades.

The Pilsner host is authoritative for its local resources. Projects preserve
lexical identity; workspaces may share a checkout. Worktree creation reserves
identity before side effects and reports incomplete setup. Never discard dirty
work silently. Agents, provider processes, open tabs and archived records are
independent. Preserve ordered prompts, model and mode, native handles, complete
turn recovery, child relationships, permission choices and explicit uncertainty
when an external result is unknown. A client disconnect is not a cancellation.

Maintain direct, VPN, SSH and self-hosted encrypted relay connections. Access
must use revocable identities and explicit subscriptions. Keep local scheduling,
MCP, provider customization, editing, terminals, browser tools, Git, mobile,
notifications, first-party integrations and customer-operated Hub in Pilsner.
Hub accepts verified events, deduplicates delivery, applies trigger and workspace
grants, dispatches to authorized machines, reuses conversation affinity and
records completion. Support embedded and PostgreSQL deployments.

Enterprise governs actions mediated by Pilsner. Administration includes identity,
SCIM, roles, fleet enrollment and retirement, deterministic restrictive policies,
live approvals, signed capability-limited automation, audit and SIEM. Default to
metadata only. Enterprise is licensed per enrolled execution machine per month
or year. Signed offline policy is bounded by the paid term. Expiration has no
grace period. Preserve data and independent local access without upgrading the
authority of a running operation. Only separate commercial services take payment
and issue licenses. The buyer's browser redirect cannot authorize fulfillment.

## Acceptance

Use disposable homes, ports and synthetic fixtures first. Keep every existing
installation independently usable. Migration is previewable, staged, validated
and reversible; pending work stays inert. Verify ordinary development, three
parallel worktrees, remote continuation, Hub follow-ups, identity and policy
onboarding, offline expiry, owner recovery, and purchase through reactivation.
Require direct evidence for desktop, browsers, mobile, Linux, Windows and macOS.
Test signed updates and rollback, release artifacts, clean public source builds,
deployment and recovery. Measure performance and exercise restart recovery. The owner removed the long soak requirement.

Integrate isolated worktrees on private main. Keep build output on the dedicated
build volume. Never commit installation credentials or private deployment data.
Publish only a separately reviewed allowlisted export. Each incorporated
upstream change requires a pinned revision and regression evidence.
