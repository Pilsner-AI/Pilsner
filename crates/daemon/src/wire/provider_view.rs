//! Provider names are part of the client's wire vocabulary, not an access grant.
use super::*;

#[derive(Clone, Copy, Default)]
pub(super) struct ProviderView {
    pub(super) all: bool,
    pub(super) encoding: Capabilities,
}

impl ProviderView {
    pub(super) fn negotiate(hello: &Value) -> Self {
        let caps = &hello["capabilities"];
        Self {
            all: caps["all_providers"] == true
                || hello["appVersion"].as_str().is_some_and(current_vocabulary),
            encoding: Capabilities::from_client(caps),
        }
    }

    pub(super) fn includes(self, provider: &str) -> bool {
        self.all || matches!(provider, "claude" | "codex" | "opencode")
    }
}

// Before 0.1.45 the provider enum was closed. Both pins compare the
// numeric release, ignoring the prerelease label.
fn current_vocabulary(version: &str) -> bool {
    let base = version.split_once('-').map_or(version, |(base, _)| base);
    let mut parts = base.split('.');
    let mut release = [0u64; 3];
    for n in &mut release {
        let Some(part) = parts.next() else { break };
        let Ok(value) = part.parse() else {
            return false;
        };
        *n = value;
    }
    parts.next().is_none() && release >= [0, 1, 45]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_explicit_support_or_a_known_compatible_release() {
        for (hello, expected) in [
            (json!({}), false),
            (json!({"appVersion":"0.1.44"}), false),
            (json!({"appVersion":"0.1.45-beta.4"}), true),
            (json!({"appVersion":"0.20.1"}), true),
            (
                json!({"appVersion":"0.21.3","capabilities":{"all_providers":false}}),
                true,
            ),
            (
                json!({"appVersion":"unknown","capabilities":{"all_providers":"true"}}),
                false,
            ),
            (
                json!({"appVersion":"0.1.0","capabilities":{"all_providers":true}}),
                true,
            ),
        ] {
            let view = ProviderView::negotiate(&hello);
            assert_eq!(view.includes("pi"), expected);
            for provider in ["claude", "codex", "opencode"] {
                assert!(view.includes(provider));
            }
        }
    }
}
