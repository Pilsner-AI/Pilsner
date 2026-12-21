use super::*;
use std::{cell::Cell, fs, os::unix::fs::symlink};
use tempfile::tempdir;

const OWNER: &str = "srv_skills_fixture";
const OLD: &[(&str, &str)] = &[("pilsner-setup", "original\n")];
const NEW: &[(&str, &str)] = &[("pilsner-setup", "updated\n")];
const SLUG: &str = "pilsner-setup";
const A: &str = ".agents/skills/pilsner-setup";
const C: &str = ".claude/skills/pilsner-setup";
const G: &str = ".gemini/config/skills/pilsner-setup";

fn selection() -> BTreeSet<String> {
    BTreeSet::from([SLUG.to_owned()])
}

#[test]
fn owned_install_upgrade_and_remove_are_repeat_safe() -> Result<()> {
    let home = tempdir()?;
    let home = home.path();
    let same = selection();
    let empty = BTreeSet::new();
    let initial = inspect(home, OWNER, OLD)?;
    assert_eq!(initial.missing, same);
    assert!(initial.installed.is_empty());
    assert!(fs::read_dir(home)?.next().is_none());

    apply(home, OWNER, OLD, &same, &empty, || Ok(()))?;
    apply(home, OWNER, OLD, &same, &empty, || Ok(()))?;
    for target in [A, C, G] {
        let path = home.join(target);
        assert_eq!(fs::read_to_string(path.join(DOC))?, "original\n");
        assert_eq!(fs::metadata(path.join(MARKER))?.mode() & 0o777, 0o600);
    }
    let managed = inspect(home, OWNER, NEW)?;
    assert_eq!(managed.installed, same);
    assert_eq!(managed.changed, same);
    assert!(managed.blocked.is_empty());
    assert!(managed.missing.is_empty());

    apply(home, OWNER, NEW, &same, &empty, || Ok(()))?;
    assert!(inspect(home, OWNER, NEW)?.changed.is_empty());
    for target in [A, C, G] {
        assert_eq!(
            fs::read_to_string(home.join(target).join(DOC))?,
            "updated\n"
        );
    }
    let unrelated = home.join(".agents/skills/custom");
    fs::create_dir(&unrelated)?;
    fs::write(unrelated.join(DOC), "keep")?;
    // The bundle's requested removal needn't match the old, valid marker digest.
    apply(home, OWNER, OLD, &empty, &same, || Ok(()))?;
    apply(home, OWNER, OLD, &empty, &same, || Ok(()))?;
    assert_eq!(inspect(home, OWNER, NEW)?.missing, same);
    assert_eq!(fs::read_to_string(unrelated.join(DOC))?, "keep");
    assert_eq!(fs::read_dir(home.join(".agents/skills"))?.count(), 1);
    Ok(())
}

#[test]
fn drift_foreign_owners_and_extra_files_are_blocked_before_any_write() -> Result<()> {
    let home = tempdir()?;
    let home = home.path();
    let chosen = selection();
    let empty = BTreeSet::new();
    apply(home, OWNER, OLD, &chosen, &empty, || Ok(()))?;
    let changed = home.join(G).join(DOC);
    fs::write(&changed, "local edit")?;
    let view = inspect(home, OWNER, NEW)?;
    assert_eq!(view.installed, chosen);
    assert_eq!(view.changed, chosen);
    assert_eq!(view.blocked, chosen);
    assert!(apply(home, OWNER, NEW, &chosen, &empty, || Ok(())).is_err());
    assert!(apply(home, OWNER, OLD, &empty, &chosen, || Ok(())).is_err());
    assert_eq!(fs::read_to_string(home.join(A).join(DOC))?, "original\n");
    assert_eq!(fs::read_to_string(&changed)?, "local edit");

    fs::write(&changed, "original\n")?;
    let extra = home.join(C).join("notes.txt");
    fs::write(&extra, "do not remove")?;
    assert!(apply(home, OWNER, OLD, &empty, &chosen, || Ok(())).is_err());
    assert_eq!(fs::read_to_string(&extra)?, "do not remove");
    assert_eq!(inspect(home, "srv_other", OLD)?.blocked, chosen);
    Ok(())
}

#[test]
fn no_follow_home_roots_and_entries_with_safe_rejection() -> Result<()> {
    let home = tempdir()?;
    let home = home.path();
    let outside = tempdir()?;
    let outside = outside.path();
    let chosen = selection();
    let empty = BTreeSet::new();
    fs::create_dir(outside.join("skills"))?;
    symlink(outside, home.join(".claude"))?;
    assert_eq!(inspect(home, OWNER, OLD)?.blocked, chosen);
    assert!(apply(home, OWNER, OLD, &chosen, &empty, || Ok(())).is_err());
    assert!(!home.join(".agents").exists());
    assert!(!outside.join("skills").join(SLUG).exists());
    let link = home.join("linked-home");
    symlink(outside, &link)?;
    assert!(inspect(&link, OWNER, OLD).is_err());
    assert!(inspect(&link.join("skills"), OWNER, OLD).is_err());
    fs::remove_file(home.join(".claude"))?;
    apply(home, OWNER, OLD, &chosen, &empty, || Ok(()))?;
    let body = home.join(A).join(DOC);
    fs::remove_file(&body)?;
    let external = outside.join("contents");
    fs::write(&external, "original\n")?;
    symlink(&external, &body)?;
    assert!(apply(home, OWNER, NEW, &chosen, &empty, || Ok(())).is_err());
    assert!(apply(home, OWNER, OLD, &empty, &chosen, || Ok(())).is_err());
    assert_eq!(fs::read_to_string(external)?, "original\n");
    assert!(body.symlink_metadata()?.is_symlink());
    Ok(())
}

#[test]
fn reauthorization_checks_the_anchor_and_current_entry_before_publication() -> Result<()> {
    let home = tempdir()?;
    let home = home.path();
    let outside = tempdir()?;
    let chosen = selection();
    let empty = BTreeSet::new();
    apply(home, OWNER, OLD, &chosen, &empty, || Ok(()))?;
    let calls = Cell::new(0);
    assert!(
        apply(home, OWNER, NEW, &chosen, &empty, || {
            calls.set(calls.get() + 1);
            if calls.get() == 3 {
                // This runs after the replacement was staged and before its publication.
                fs::rename(home.join(".agents/skills"), home.join(".agents/original"))?;
                symlink(outside.path(), home.join(".agents/skills"))?;
            }
            Ok(())
        })
        .is_err()
    );
    assert_eq!(calls.get(), 3);
    assert_eq!(
        fs::read_to_string(home.join(".agents/original").join(SLUG).join(DOC))?,
        "original\n"
    );
    assert!(fs::read_dir(outside.path())?.next().is_none());
    assert_eq!(fs::read_to_string(home.join(C).join(DOC))?, "original\n");

    fs::remove_file(home.join(".agents/skills"))?;
    fs::rename(home.join(".agents/original"), home.join(".agents/skills"))?;
    let calls = Cell::new(0);
    let result = apply(home, OWNER, NEW, &chosen, &empty, || {
        calls.set(calls.get() + 1);
        if calls.get() == 3 {
            fs::write(home.join(A).join(DOC), "new local edit")?;
        }
        Ok(())
    });
    assert!(result.is_err());
    assert_eq!(
        fs::read_to_string(home.join(A).join(DOC))?,
        "new local edit"
    );
    Ok(())
}

#[test]
fn denial_and_invalid_selection_leave_home_untouched() -> Result<()> {
    let home = tempdir()?;
    let invalid = BTreeSet::from(["../unknown".to_owned()]);
    let empty = BTreeSet::new();
    let denied = apply(home.path(), OWNER, OLD, &selection(), &empty, || {
        bail!("fixture denied")
    });
    assert!(denied.unwrap_err().to_string().contains("fixture denied"));
    assert!(apply(home.path(), OWNER, OLD, &invalid, &empty, || Ok(())).is_err());
    assert!(fs::read_dir(home.path())?.next().is_none());
    Ok(())
}
