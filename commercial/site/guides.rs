//! The static export and the self-hosted service use the same public guides.
pub struct Guide {
    pub path: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub body: &'static str,
}

impl Guide {
    pub fn render(&self) -> std::borrow::Cow<'static, str> {
        let Some((section, _)) = self.path[1..].split_once('/') else {
            return self.body.into();
        };
        let (path, label) = match section {
            "guides" => ("/guides", "Field guides"),
            "use-cases" => ("/use-cases", "Use cases"),
            "providers" => ("/providers", "Providers"),
            "compare" => ("/compare", "Compare tools"),
            "operations" => ("/guides#operations", "Host operations"),
            "cli" => ("/guides#cli", "CLI tutorials"),
            "swarms" => ("/swarms", "Swarm Control"),
            "research" => ("/research", "Research"),
            "experiments" => ("/experiments", "Experiments"),
            "upstream-ideas" => ("/research", "Research"),
            _ => panic!("unknown guide section {section}"),
        };
        let links = format!(
            r#"<nav aria-label="Breadcrumb" class="crumbs" itemscope itemtype="https://schema.org/BreadcrumbList">
      <span itemprop="itemListElement" itemscope itemtype="https://schema.org/ListItem"><a itemprop="item" href="/"><span itemprop="name">Pilsner</span></a><meta itemprop="position" content="1"></span>
      <span itemprop="itemListElement" itemscope itemtype="https://schema.org/ListItem"><a itemprop="item" href="{path}"><span itemprop="name">{label}</span></a><meta itemprop="position" content="2"></span>
      <span itemprop="itemListElement" itemscope itemtype="https://schema.org/ListItem" aria-current="page"><span itemprop="name">{}</span><meta itemprop="position" content="3"></span>
    </nav>"#,
            self.title
        );
        self.body.replacen("<!-- breadcrumbs -->", &links, 1).into()
    }
}

pub const GUIDES: &[Guide] = &[
    Guide {
        path: "/contact",
        title: "Contact Pilsner",
        description: "Ask a product question, discuss Enterprise, request support or send private feedback to the Pilsner team.",
        body: include_str!("contact.html"),
    },
    Guide {
        path: "/privacy",
        title: "Website privacy",
        description: "How Pilsner handles website analytics, protects the contact form and uses the information you send.",
        body: include_str!("privacy.html"),
    },
    Guide {
        path: "/security",
        title: "Security",
        description: "Understand Pilsner's execution boundaries, access controls, recovery practices and vulnerability reporting path.",
        body: include_str!("security.html"),
    },
    Guide {
        path: "/integrations",
        title: "Integrations",
        description: "Connect coding agents, Git forges, terminals and self-hosted automation while keeping execution on your chosen machines.",
        body: include_str!("integrations.html"),
    },
    Guide {
        path: "/changelog",
        title: "Changelog",
        description: "Follow Pilsner releases, qualification evidence, compatibility notes and upcoming packages.",
        body: include_str!("changelog.html"),
    },
    Guide {
        path: "/cli/isolated-runs",
        title: "Run in a separate Git worktree",
        description: "Pick an existing workspace or start an Atlas task on a separate branch from a known commit.",
        body: include_str!("articles/cli/isolated-runs.html"),
    },
    Guide {
        path: "/cli/structured-output",
        title: "Get structured JSON from a run",
        description: "Use a JSON schema to turn an Atlas review into a result your script can validate and read.",
        body: include_str!("articles/cli/structured-output.html"),
    },
    Guide {
        path: "/cli/environment",
        title: "Set project variables for one agent",
        description: "Give an Atlas agent sample settings that stay with its provider across follow-up turns.",
        body: include_str!("articles/cli/environment.html"),
    },
    Guide {
        path: "/cli/retry-a-run",
        title: "Retry a run without duplicating it",
        description: "Save a request key before starting an Atlas run so you can recover the same agent after a lost reply.",
        body: include_str!("articles/cli/retry-a-run.html"),
    },
    Guide {
        path: "/workflows",
        title: "Developer workflows",
        description: "Walk through three Atlas examples: parallel Git worktrees, regression review, and recovery after a disconnect.",
        body: include_str!("workflows.html"),
    },
    Guide {
        path: "/providers",
        title: "Coding agent providers",
        description: "Connect existing coding agents, choose a model in the right workspace, and diagnose a missing provider.",
        body: include_str!("providers.html"),
    },
    Guide {
        path: "/self-hosting",
        title: "Self-hosting and data",
        description: "Choose where Pilsner runs, connect from another device, and understand what to back up.",
        body: include_str!("self-hosting.html"),
    },
    Guide {
        path: "/roam",
        title: "Pilsner Roam collaboration",
        description: "Share a coding workspace with people and agents, choose clear roles, and continue from anywhere.",
        body: include_str!("roam.html"),
    },
    Guide {
        path: "/swarms",
        title: "GUI-first swarm control",
        description: "Build and direct agent swarms with a visual DAG, budgets, approvals, evaluator gates, artifacts and recovery controls.",
        body: include_str!("swarms.html"),
    },
    Guide {
        path: "/research",
        title: "Open-source agent research",
        description: "See which ideas Pilsner adopted from open agent projects, how provenance is recorded, and which capabilities remain behavioral references.",
        body: include_str!("research.html"),
    },
    Guide {
        path: "/experiments",
        title: "Bounded agent experiments",
        description: "Run fixed-budget, evaluator-protected experiments on a local or remote device, compare attempts, and keep the evidence in Pilsner.",
        body: include_str!("experiments.html"),
    },
    Guide {
        path: "/upstream-ideas",
        title: "Upstream ideas ledger",
        description: "A provenance-first map of adopted behavior from Codex, Hermes, Pi, Oh My Pi, Goose, OpenHands, OpenCode, Aider and SWE-agent.",
        body: include_str!("upstream-ideas.html"),
    },
    Guide {
        path: "/hub",
        title: "Hub automation",
        description: "Take a repeatable code review from a local prompt to a self-hosted Hub workflow with a recorded outcome.",
        body: include_str!("hub.html"),
    },
    Guide {
        path: "/enterprise",
        title: "Enterprise",
        description: "Plan a Pilsner rollout with machine enrollment, identity, offline policy, and audit controls.",
        body: include_str!("enterprise.html"),
    },
    Guide {
        path: "/compare",
        title: "Compare coding agent orchestrators",
        description: "Compare Pilsner, OpenBot, T3 Code, Paseo, Conductor and more on execution hosts, Git worktrees, automation and coding agents.",
        body: include_str!("compare.html"),
    },
    Guide {
        path: "/guides",
        title: "Coding agent guides",
        description: "Follow practical Pilsner tutorials for setting up a project, running coding agents in parallel, reviewing changes and recovering work.",
        body: include_str!("guides.html"),
    },
    Guide {
        path: "/compare/openbot",
        title: "Pilsner vs OpenBot",
        description: "Compare OpenBot's persistent teammates and shared channels with Pilsner's Git worktrees, review tools and self-hosted agents.",
        body: include_str!("articles/compare/openbot.html"),
    },
    Guide {
        path: "/compare/t3-code",
        title: "Pilsner vs T3 Code",
        description: "Compare T3 Code and Pilsner for parallel coding, worktrees, remote access, scheduled tasks and webhook automation.",
        body: include_str!("articles/compare/t3-code.html"),
    },
    Guide {
        path: "/compare/paseo",
        title: "Pilsner vs Paseo",
        description: "Compare Paseo and Pilsner for self-hosted coding agents, remote clients, workspace recovery and Hub automation.",
        body: include_str!("articles/compare/paseo.html"),
    },
    Guide {
        path: "/compare/conductor",
        title: "Pilsner vs Conductor",
        description: "Choose between Conductor's Mac and cloud workspaces and a Pilsner host you operate yourself.",
        body: include_str!("articles/compare/conductor.html"),
    },
    Guide {
        path: "/compare/warp",
        title: "Pilsner vs Warp",
        description: "Compare Warp's terminal and Factories with Pilsner's self-hosted daemon, worktree review and Hub dispatch.",
        body: include_str!("articles/compare/warp.html"),
    },
    Guide {
        path: "/compare/openhands",
        title: "Pilsner vs OpenHands",
        description: "Compare OpenHands Agent Canvas, Cloud and Enterprise with a Pilsner host for issue-driven work and parallel checkouts.",
        body: include_str!("articles/compare/openhands.html"),
    },
    Guide {
        path: "/compare/emdash",
        title: "Pilsner vs Emdash",
        description: "Compare Emdash Classic, the Emdash 2.0 preview and Pilsner for local and remote coding sessions.",
        body: include_str!("articles/compare/emdash.html"),
    },
    Guide {
        path: "/compare/orca",
        title: "Pilsner vs Orca",
        description: "Compare Orca's editor, remote workspaces and automation with Pilsner's self-hosted execution and Hub.",
        body: include_str!("articles/compare/orca.html"),
    },
    Guide {
        path: "/compare/paradev",
        title: "Pilsner vs Paradev",
        description: "Compare Paradev and Pilsner for local worktrees, remote machines, managed execution and issue automation.",
        body: include_str!("articles/compare/paradev.html"),
    },
    Guide {
        path: "/compare/herdr",
        title: "Pilsner vs Herdr",
        description: "Compare Herdr's persistent terminal panes with Pilsner's agent sessions, workspaces and review tools.",
        body: include_str!("articles/compare/herdr.html"),
    },
    Guide {
        path: "/compare/devin",
        title: "Pilsner vs Devin",
        description: "Compare Devin Cloud, the local CLI and desktop worktrees with Pilsner's self-hosted agent model.",
        body: include_str!("articles/compare/devin.html"),
    },
    Guide {
        path: "/compare/codex",
        title: "Pilsner vs Codex",
        description: "Compare Pilsner's GUI-first swarm control with Codex app-server sessions, skills, and local execution.",
        body: include_str!("articles/compare/codex.html"),
    },
    Guide {
        path: "/compare/hermes",
        title: "Pilsner vs Hermes Agent",
        description: "Compare Pilsner's bounded Rust supervisor with Hermes memory, gateways, and subagent workflows.",
        body: include_str!("articles/compare/hermes.html"),
    },
    Guide {
        path: "/compare/pi",
        title: "Pilsner vs Pi",
        description: "Compare Pilsner's visual workspaces and experiments with Pi's terminal sessions, extensions, and model catalog.",
        body: include_str!("articles/compare/pi.html"),
    },
    Guide {
        path: "/compare/oh-my-pi",
        title: "Pilsner vs Oh My Pi",
        description: "Compare Rust-native supervision and GUI controls with Oh My Pi's coding modes, LSP, DAP, and extensions.",
        body: include_str!("articles/compare/oh-my-pi.html"),
    },
    Guide {
        path: "/compare/goose",
        title: "Pilsner vs Goose",
        description: "Compare Pilsner's self-hosted workspace and swarm model with Goose ACP extensions and approvals.",
        body: include_str!("articles/compare/goose.html"),
    },
    Guide {
        path: "/compare/opencode",
        title: "Pilsner vs OpenCode",
        description: "Compare Pilsner's desktop and browser control center with OpenCode's terminal sessions and permission modes.",
        body: include_str!("articles/compare/opencode.html"),
    },
    Guide {
        path: "/compare/aider",
        title: "Pilsner vs Aider",
        description: "Compare Pilsner's multi-host orchestration with Aider's repo map, architect mode, and edit loop.",
        body: include_str!("articles/compare/aider.html"),
    },
    Guide {
        path: "/compare/swe-agent",
        title: "Pilsner vs SWE-agent",
        description: "Compare Pilsner experiments and evidence with SWE-agent's reproducible task configurations and evaluations.",
        body: include_str!("articles/compare/swe-agent.html"),
    },
    Guide {
        path: "/providers/codex",
        title: "Codex on your own host",
        description: "Refresh Codex models, choose supported reasoning options and run a focused test review.",
        body: include_str!("articles/providers/codex.html"),
    },
    Guide {
        path: "/providers/claude-code",
        title: "Claude Code in an existing workspace",
        description: "Check Claude Code setup on your host, investigate a cache miss and inspect permission modes.",
        body: include_str!("articles/providers/claude-code.html"),
    },
    Guide {
        path: "/providers/opencode",
        title: "OpenCode models and variants",
        description: "Find an OpenCode model ID and check which thinking options it supports before launching a review.",
        body: include_str!("articles/providers/opencode.html"),
    },
    Guide {
        path: "/providers/copilot",
        title: "GitHub Copilot through ACP",
        description: "Start a first Copilot review from Pilsner and discover the session controls it offers.",
        body: include_str!("articles/providers/copilot.html"),
    },
    Guide {
        path: "/providers/pi",
        title: "Pi and its thinking levels",
        description: "Refresh the Pi model catalog, select an advertised thinking level and diagnose rejected selections.",
        body: include_str!("articles/providers/pi.html"),
    },
    Guide {
        path: "/providers/acp",
        title: "Configure a custom ACP agent",
        description: "Register a trusted Agent Client Protocol executable and choose when to enable provider discovery.",
        body: include_str!("articles/providers/acp.html"),
    },
    Guide {
        path: "/providers/choosing-a-model",
        title: "Choose a coding model",
        description: "Compare a provider default and a specific model on the same small review task.",
        body: include_str!("articles/providers/choosing-a-model.html"),
    },
    Guide {
        path: "/guides/project-setup",
        title: "Set up a project",
        description: "Register a Git checkout, choose a workspace and decide which setup commands to trust.",
        body: include_str!("articles/guides/project-setup.html"),
    },
    Guide {
        path: "/guides/parallel-worktrees",
        title: "Run agents in parallel with Git worktrees",
        description: "Use separate branches for two coding tasks, compare their diffs and finish without moving your main checkout.",
        body: include_str!("articles/guides/parallel-worktrees.html"),
    },
    Guide {
        path: "/guides/review-a-diff",
        title: "Review an agent's diff",
        description: "Follow an offline map fix from the proposed change to the missing regression test.",
        body: include_str!("articles/guides/review-a-diff.html"),
    },
    Guide {
        path: "/guides/queue-and-steer",
        title: "Queue, steer or interrupt",
        description: "Choose whether to save a follow-up for later, correct a running turn or stop it for inspection.",
        body: include_str!("articles/guides/queue-and-steer.html"),
    },
    Guide {
        path: "/guides/resume-a-session",
        title: "Resume an agent session",
        description: "Reconnect to a running agent and check its last confirmed action before submitting another prompt.",
        body: include_str!("articles/guides/resume-a-session.html"),
    },
    Guide {
        path: "/guides/remote-development",
        title: "Code on a remote machine",
        description: "Choose where to run Pilsner and reconnect to a remote project from your laptop.",
        body: include_str!("articles/guides/remote-development.html"),
    },
    Guide {
        path: "/guides/backup-and-restore",
        title: "Back up and restore a host",
        description: "Rehearse recovery in a separate home, inspect held work and verify the checkout before restarting agents.",
        body: include_str!("articles/guides/backup-and-restore.html"),
    },
    Guide {
        path: "/guides/troubleshoot-a-provider",
        title: "Troubleshoot a provider",
        description: "Distinguish an absent agent executable from a missing model, a stale catalog or a sign-in problem.",
        body: include_str!("articles/guides/troubleshoot-a-provider.html"),
    },
    Guide {
        path: "/swarms/builder",
        title: "Build a visual swarm graph",
        description: "Turn a multi-agent goal into a reviewable DAG before any child starts.",
        body: include_str!("articles/swarms/builder.html"),
    },
    Guide {
        path: "/swarms/direct",
        title: "Direct a running swarm",
        description: "See the graph, intervene with intent, and leave a durable record of every decision.",
        body: include_str!("articles/swarms/direct.html"),
    },
    Guide {
        path: "/swarms/policy",
        title: "Bound swarm autonomy",
        description: "Use budgets and risk classes to scale delegation without losing the boundary.",
        body: include_str!("articles/swarms/policy.html"),
    },
    Guide {
        path: "/swarms/evidence",
        title: "Review swarm evidence",
        description: "Keep typed artifacts, evaluator gates, and provenance attached to every run.",
        body: include_str!("articles/swarms/evidence.html"),
    },
    Guide {
        path: "/swarms/recovery",
        title: "Recover a swarm",
        description: "Reconnect to the same run, inspect receipts, and resume from the last durable boundary.",
        body: include_str!("articles/swarms/recovery.html"),
    },
    Guide {
        path: "/compare/maestro",
        title: "Pilsner vs Maestro",
        description: "Compare Maestro Federation and Cue with the Pilsner daemon and Hub for remote sessions, handoffs and scheduled reviews.",
        body: include_str!("articles/compare/maestro.html"),
    },
    Guide {
        path: "/use-cases",
        title: "Coding agent use cases",
        description: "Try six sample briefs for code review, bug triage, release engineering, documentation, maintenance and onboarding.",
        body: include_str!("use-cases.html"),
    },
    Guide {
        path: "/use-cases/code-review",
        title: "Code review",
        description: "Check the behavior a patch promises, find the most useful missing test and separate findings from guesses.",
        body: include_str!("articles/use-cases/code-review.html"),
    },
    Guide {
        path: "/use-cases/bug-triage",
        title: "Bug triage",
        description: "Turn an intermittent bug report into a reproducible case with a small, failing test.",
        body: include_str!("articles/use-cases/bug-triage.html"),
    },
    Guide {
        path: "/use-cases/documentation",
        title: "Documentation",
        description: "Verify the commands and expected output in a tutorial before writing the guide.",
        body: include_str!("articles/use-cases/documentation.html"),
    },
    Guide {
        path: "/use-cases/release-engineering",
        title: "Release engineering",
        description: "Review a release candidate against a known baseline, including migration and recovery steps.",
        body: include_str!("articles/use-cases/release-engineering.html"),
    },
    Guide {
        path: "/use-cases/legacy-code",
        title: "Legacy code",
        description: "Trace an unfamiliar call path and protect existing behavior before making a change.",
        body: include_str!("articles/use-cases/legacy-code.html"),
    },
    Guide {
        path: "/use-cases/team-onboarding",
        title: "Team onboarding",
        description: "Give a new teammate a contained first change and a practical review checklist.",
        body: include_str!("articles/use-cases/team-onboarding.html"),
    },
    Guide {
        path: "/operations/choose-a-host",
        title: "Choose a host",
        description: "Compare a laptop with a shared build machine using a two-task trial, then assign an owner and a backup operator.",
        body: include_str!("articles/operations/choose-a-host.html"),
    },
    Guide {
        path: "/operations/workspace-isolation",
        title: "Keep workspaces isolated",
        description: "Check which paths, databases and ports two worktrees still share before running development servers together.",
        body: include_str!("articles/operations/workspace-isolation.html"),
    },
    Guide {
        path: "/operations/plan-a-pilot",
        title: "Run a one-week team pilot",
        description: "Try one repository with two teammates and decide when to expand using a review and a recovery drill.",
        body: include_str!("articles/operations/plan-a-pilot.html"),
    },
    Guide {
        path: "/operations/incident-handoff",
        title: "Hand off an interrupted run",
        description: "Use a timestamped handoff to find the original agent, check held work and decide when to retry.",
        body: include_str!("articles/operations/incident-handoff.html"),
    },
];

/// Only public pages belong in the local search index. Keeping the links in
/// a template lets offline_links rewrite them just like ordinary navigation.
pub fn with_search(html: &str) -> String {
    use std::fmt::Write;
    use std::sync::LazyLock;
    static INDEX: LazyLock<String> = LazyLock::new(|| {
        let mut entries = String::new();
        let mut add = |path: &str, title: &str, description: &str, keywords: &str| {
            let escape = |text: &str| {
                text.replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('"', "&quot;")
            };
            write!(
                entries,
                r#"<a href="{}" data-terms="{}"><strong>{}</strong><span>{}</span></a>"#,
                escape(path),
                escape(keywords),
                escape(title),
                escape(description)
            )
            .unwrap();
        };
        add(
            "/docs",
            "Pilsner documentation",
            "Start the daemon, create a workspace and run your first agent.",
            "help install start local cli owner sso scim identity support security",
        );
        add(
            "/",
            "Interactive workspace demo",
            "See three agents at work in the Atlas repository.",
            "home product",
        );
        add(
            "/download",
            "Downloads",
            "Check build availability and verify package checksums.",
            "install release",
        );
        add(
            "/pricing",
            "Pricing and licensing",
            "See what's free, what an Enterprise license unlocks, and how to count enrolled machines.",
            "license billing",
        );
        for guide in GUIDES {
            let flags = guide
                .body
                .split_whitespace()
                .filter_map(|word| word.strip_prefix("--"))
                .map(|word| {
                    word.split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
                        .next()
                        .unwrap()
                })
                .filter(|word| !word.is_empty())
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect::<Vec<_>>()
                .join(" ");
            add(
                guide.path,
                guide.title,
                guide.description,
                &format!("{} {flags}", guide.path),
            );
        }
        entries
    });
    html.replace("<!-- search index -->", &INDEX)
}

pub fn with_metadata(mut html: String, title: &str, description: &str) -> String {
    for (prefix, end, value) in [
        ("<title>", "</title>", title),
        (
            r#"<meta name="description" content=""#,
            r#"">"#,
            description,
        ),
    ] {
        let start = html.find(prefix).expect("missing site metadata") + prefix.len();
        let until = start + html[start..].find(end).expect("unterminated site metadata");
        html.replace_range(start..until, value);
    }
    html
}
