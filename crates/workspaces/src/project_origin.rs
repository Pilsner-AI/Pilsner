//! Obtain local origin identity without invoking Git or following includes.
use cap_fs_ext::DirExt;
use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
};

const CONFIG_LIMIT: usize = 64 * 1024;
const PARENT_LIMIT: usize = 32;

/// Report one simple explicit origin on the enclosing repository and its project suffix.
/// Linked checkouts, includes and ambiguous configurations leave the identity ungrouped.
pub fn read(project: &Path) -> Option<(String, PathBuf)> {
    if !project.is_absolute() || project.canonicalize().ok()?.as_path() != project {
        return None;
    }
    for root in project.ancestors().take(PARENT_LIMIT) {
        let checkout = crate::files::open_dir(root).ok()?;
        let git = match checkout.open_dir_nofollow(".git") {
            Ok(git) => git,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(_) => return None,
        };
        let config = crate::files::bounded_text(&git, "config", CONFIG_LIMIT).ok()?;
        let origin = origin(&config)?;
        return Some((
            origin.to_owned(),
            project.strip_prefix(root).ok()?.to_owned(),
        ));
    }
    None
}

fn origin(config: &str) -> Option<&str> {
    let mut in_origin = false;
    let mut found = None;
    for line in config.lines().map(str::trim) {
        if line.ends_with('\\') {
            return None;
        }
        if line.starts_with('[') {
            let section = line.strip_prefix('[')?.strip_suffix(']')?.trim();
            let section_lower = section.to_ascii_lowercase();
            let section_name = section_lower.split_ascii_whitespace().next()?;
            if matches!(section_name, "include" | "includeif" | "include.path") {
                return None;
            }
            in_origin = section == "remote \"origin\"" || section == "remote.origin";
        } else if in_origin
            && let Some((key, value)) = line.split_once('=')
            && key.trim().eq_ignore_ascii_case("url")
        {
            let value = value.trim().trim_matches('"');
            if value.is_empty()
                || value.contains(['"', '\\', '#', ';'])
                || found.replace(value).is_some()
            {
                return None;
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_config_has_one_origin_and_never_loads_includes() {
        assert_eq!(
            origin("[remote \"origin\"]\n\turl = https://example.test/a/b.git\n"),
            Some("https://example.test/a/b.git")
        );
        assert!(origin("[remote \"origin\"]\nurl = first\nurl = second").is_none());
        assert!(
            origin(
                "[remote \"origin\"]\nurl = remote\n[includeIf \"gitdir:/any\"]\npath = /secret"
            )
            .is_none()
        );
    }
}
