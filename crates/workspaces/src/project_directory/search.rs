//! Directory names only. Do not index the contents of an owner's home.
use super::open_parent;
use std::{
    collections::{BTreeSet, VecDeque},
    path::{Component, Path, PathBuf},
    time::{Duration, Instant},
};

const SCAN_LIMIT: usize = 20_000;
const FOLDER_LIMIT: usize = 2_048;

fn visible(name: &str) -> bool {
    !name.starts_with('.')
        && !name.chars().any(char::is_control)
        && !matches!(name, "node_modules" | "target" | "__pycache__" | "vendor")
        && !(cfg!(target_os = "macos") && name.eq_ignore_ascii_case("Library"))
}

fn rank(name: &str, query: &str) -> Option<u8> {
    let name = name.to_lowercase();
    if name == query {
        return Some(0);
    }
    if name.starts_with(query) {
        return Some(1);
    }
    if name.contains(query) {
        return Some(2);
    }
    let mut chars = name.chars();
    query
        .chars()
        .all(|want| chars.any(|c| c == want))
        .then_some(3)
}

/// A rooted query browses one level. A bare name searches breadth first,
/// opening each component without following symlinks, even after a rename.
pub fn suggest(root: &Path, private: &Path, input: &str, limit: usize) -> Vec<PathBuf> {
    let input = input.trim();
    if input.is_empty() || input.len() > 1024 || limit == 0 || root.parent().is_none() {
        return Vec::new();
    }
    let path = Path::new(input);
    let scoped = path
        .strip_prefix("~")
        .or_else(|_| path.strip_prefix(root))
        .ok()
        .or_else(|| {
            (!path.is_absolute()
                && (path.components().count() > 1 || input.ends_with(std::path::is_separator)))
            .then_some(path)
        });
    let (start, query, recursive) = if let Some(relative) = scoped {
        if relative.components().any(
            |part| !matches!(part, Component::Normal(name) if name.to_str().is_some_and(visible)),
        ) {
            return Vec::new();
        }
        if input.ends_with(std::path::is_separator) || relative.as_os_str().is_empty() {
            (root.join(relative), String::new(), false)
        } else {
            let Some(file) = relative.file_name().and_then(|s| s.to_str()) else {
                return Vec::new();
            };
            (
                root.join(relative.parent().unwrap_or(Path::new(""))),
                file.to_lowercase(),
                false,
            )
        }
    } else if path.is_absolute() || path.components().count() != 1 {
        return Vec::new();
    } else {
        (root.to_owned(), input.to_lowercase(), true)
    };
    let deadline = Instant::now() + Duration::from_millis(250);
    let mut pending = VecDeque::from([(start, 0)]);
    let mut best = BTreeSet::new();
    let mut visited = 0;
    let mut queued = 1;
    'search: while let Some((current, depth)) = pending.pop_front() {
        if current.starts_with(private) || Instant::now() >= deadline {
            continue;
        }
        let Ok((_, dir)) = open_parent(&current) else {
            continue;
        };
        let Ok(entries) = dir.entries() else { continue };
        for entry in entries {
            visited += 1;
            if visited > SCAN_LIMIT || Instant::now() >= deadline {
                break 'search;
            }
            let Ok(entry) = entry else { continue };
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if !visible(&name) || !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            let candidate = current.join(&name);
            if candidate.starts_with(private) {
                continue;
            }
            if recursive && depth < 7 && queued < FOLDER_LIMIT {
                pending.push_back((candidate.clone(), depth + 1));
                queued += 1;
            }
            if !private.starts_with(&candidate)
                && let Some(score) = rank(&name, &query)
            {
                best.insert((score, depth, name.len(), candidate));
                if best.len() > limit.min(100) {
                    best.pop_last();
                }
            }
        }
    }
    best.into_iter().map(|(_, _, _, path)| path).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browse_and_fuzzy_queries_stay_under_visible_home_directories() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?.join("owner");
        let private = root.join("daemon");
        let found = root.join("client/team/pilsner-desktop-fuzzy-target");
        for path in [
            &found,
            &private.join("pilsner"),
            &root.join(".off/pilsner"),
            &root.join("node_modules/pilsner"),
            &root.parent().unwrap().join("outside/pilsner"),
        ] {
            std::fs::create_dir_all(path)?;
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.parent().unwrap().join("outside"), root.join("alias"))?;
        let search = |q| suggest(&root, &private, q, 10);
        assert_eq!(search("plsnrdfzt"), std::slice::from_ref(&found));
        assert_eq!(search("~"), [root.join("client")]);
        assert_eq!(search("~/client/te"), [root.join("client/team")]);
        assert_eq!(search("client/te"), [root.join("client/team")]);
        assert_eq!(search("client/team/"), std::slice::from_ref(&found));
        assert_eq!(search("pilsner"), [found]);
        for invalid in [
            "",
            "~/../outside/",
            "../outside/",
            "alias/",
            "~/alias/",
            "~/daemon/",
            "~/.off/",
            "/etc/",
        ] {
            assert!(search(invalid).is_empty());
        }
        Ok(())
    }
}
