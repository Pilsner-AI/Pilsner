//! The static export and the self-hosted service use the same public guides.
pub struct Guide {
    pub path: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub body: &'static str,
}

pub const GUIDES: &[Guide] = &[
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
];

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
