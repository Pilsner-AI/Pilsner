//! Build-time catalog. The input contains no URLs or HTML supplied by a publisher.
use std::{collections::BTreeMap, fmt::Write, io};

const ORIGIN: &str = "https://github.com/Pilsner-AI/Pilsner/releases";
const EMPTY: &str = r#"<p class="inset">The public release catalog is being refreshed.</p>"#;

#[derive(Default)]
pub struct Catalog {
    stable: Option<Release>,
    beta: Option<Release>,
}

#[derive(Default)]
struct Release {
    version: String,
    core: [u32; 3],
    assets: BTreeMap<&'static str, (String, String)>,
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Invalid public release catalog")
}

fn number(text: &str) -> Option<u32> {
    let value = text.parse::<u32>().ok()?;
    (text == value.to_string()).then_some(value)
}

pub(super) fn version(text: &str, beta: bool) -> Option<[u32; 3]> {
    let core = if beta {
        let (core, index) = text.split_once("-beta.")?;
        number(index).filter(|&n| n > 0)?;
        core
    } else {
        text
    };
    let mut parts = core.split('.');
    let triplet = [
        number(parts.next()?)?,
        number(parts.next()?)?,
        number(parts.next()?)?,
    ];
    parts.next().is_none().then_some(triplet)
}

fn platform(file: &str, version: &str) -> Option<&'static str> {
    for (platform, label, suffix) in [
        ("linux-x86_64", "Linux / x86_64", ".tar.gz"),
        ("linux-aarch64", "Linux / ARM64", ".tar.gz"),
        ("windows-x86_64", "Windows / x86_64", ".exe"),
        ("macos-aarch64", "macOS / Apple Silicon", ".dmg"),
        ("macos-x86_64", "macOS / Intel", ".dmg"),
        (
            "desktop-linux-x86_64",
            "Linux desktop / x86_64",
            ".AppImage",
        ),
        ("android", "Android", ".apk"),
    ] {
        if let Some(build) = file
            .strip_prefix(&format!("pilsner-{platform}-{version}-"))
            .and_then(|rest| rest.strip_suffix(suffix))
            && (8..=40).contains(&build.len())
            && build.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Some(label);
        }
    }
    None
}

impl Catalog {
    pub fn parse(text: &str) -> io::Result<Self> {
        let mut result = Self::default();
        if text.is_empty() || text.len() > 8192 {
            return Err(invalid());
        }
        for line in text.lines() {
            let fields: Vec<_> = line.split('\t').collect();
            let [channel, tag, file, digest] = fields.as_slice() else {
                return Err(invalid());
            };
            let target = match *channel {
                "stable" => &mut result.stable,
                "beta" => &mut result.beta,
                _ => return Err(invalid()),
            };
            let core = version(tag, *channel == "beta").ok_or_else(invalid)?;
            let label = platform(file, tag).ok_or_else(invalid)?;
            let item = target.get_or_insert_with(|| Release {
                version: tag.to_string(),
                core,
                ..Default::default()
            });
            if item.version != *tag
                || digest.len() != 64
                || !digest.bytes().all(|b| b.is_ascii_hexdigit())
                || item
                    .assets
                    .insert(label, (file.to_string(), digest.to_string()))
                    .is_some()
            {
                return Err(invalid());
            }
        }
        if let (Some(stable), Some(beta)) = (&result.stable, &result.beta)
            && beta.core <= stable.core
        {
            result.beta = None;
        }
        Ok(result)
    }

    pub fn has_stable(&self) -> bool {
        self.stable.is_some()
    }

    pub fn render(&self, html: String, history: &super::changelog::History) -> String {
        if self.stable.is_none() && self.beta.is_none() {
            return html;
        }
        let mut rows = String::new();
        let beta_only = self.stable.is_none() && self.beta.is_some();
        if self.beta.is_some() {
            if beta_only {
                rows.push_str(r#"<nav class="channels" aria-label="Release channel"><a href="?channel=beta" aria-current="page">Beta</a></nav>"#);
            } else {
                rows.push_str(r#"<nav class="channels" aria-label="Release channel"><a href="?" aria-current="page">Stable</a><a href="?channel=beta">Beta</a></nav>"#);
            }
        }
        rows.push_str(if beta_only {
            r#"<section data-release="stable" aria-label="Stable releases" hidden>"#
        } else {
            r#"<section data-release="stable" aria-label="Stable releases">"#
        });
        if let Some(stable) = &self.stable {
            stable.render(&mut rows, "Stable", history);
        } else {
            rows.push_str(
                r#"<p class="inset">Stable qualification is in progress. The public beta below is ready to install.</p>"#,
            );
        }
        rows.push_str("</section>");
        if let Some(beta) = &self.beta {
            rows.push_str(if beta_only {
                r#"<section data-release="beta" aria-label="Beta releases">"#
            } else {
                r#"<section data-release="beta" aria-label="Beta releases" hidden>"#
            });
            beta.render(&mut rows, "Beta", history);
            rows.push_str("</section>");
        }
        html.replace(EMPTY, &rows)
    }
}

impl Release {
    fn render(&self, rows: &mut String, channel: &str, history: &super::changelog::History) {
        let version = &self.version;
        let target = history.target(version, self.core);
        write!(rows, r#"<div class="release-heading"><h2>{channel} {version}</h2><a href="{target}">What's new</a><a href="{ORIGIN}/tag/v{version}">GitHub release &#8599;</a></div>"#).unwrap();
        for (label, (file, digest)) in &self.assets {
            write!(rows, r#"<article class="release"><h3>{label}</h3><a href="{ORIGIN}/download/v{version}/{file}">Download {file} &#8595;</a><code class="checksum">SHA-256: {digest}</code></article>"#).unwrap();
        }
    }
}
