use pilsner_hub_bundle::{MAX_PARTIALS, MAX_PROMPT_BYTES, Prompt, includes, valid_partial_path};
use std::collections::{BTreeMap, BTreeSet};

#[test]
fn each_block_contributes_its_exact_text_without_recursive_expansion() {
    let prompt: Prompt = serde_yaml::from_str(
        r#"[{text: ""}, {include: partials/guide.md}, {text: "  "}, {include: partials/guide.md}]"#,
    )
    .unwrap();
    let partial = "include: partials/other.md\r\n";
    let partials = BTreeMap::from([("partials/guide.md".into(), partial)]);
    let mut used = BTreeSet::new();
    assert!(prompt.resolve(&BTreeMap::new(), &mut used).is_err());
    assert_eq!(
        prompt.resolve(&partials, &mut used).unwrap(),
        format!("\n{partial}\n  \n{partial}")
    );
    assert_eq!(used, BTreeSet::from(["partials/guide.md".into()]));
    let plain: Prompt = serde_yaml::from_str(r#""  keep spaces\n""#).unwrap();
    assert_eq!(
        plain.resolve(&partials, &mut used).unwrap(),
        "  keep spaces\n"
    );
}

#[test]
fn discovery_rejects_ambiguous_documents_and_blocks() {
    assert_eq!(includes("name: draft").unwrap(), Vec::<String>::new());
    for yaml in [
        "",
        "invalid",
        "[]",
        "steps: false",
        "steps: []\n---\nsteps: []",
        "steps: [",
    ] {
        assert!(includes(yaml).is_err(), "{yaml:?}");
    }
    for prompt in [
        "[]",
        "true",
        "null",
        "13",
        "[{}]",
        "[{text: false}]",
        "[{include: 5}]",
        "[{text: one, text: two}]",
        "[{unknown: foo, text: hello}]",
        "[{text: hello, include: partials/hash}]",
        "[[partials/guide]]",
        "[{include: ../outside.md}]",
        "[{text: null}]",
    ] {
        let error = includes(&format!("steps:\n  - prompt: {prompt}")).expect_err(prompt);
        assert_eq!(error, "Invalid workflow prompts.");
    }
}

#[test]
fn portable_paths_are_relative_and_canonical() {
    let longest = format!("partials/{}/{}", "x".repeat(251), "y".repeat(251));
    assert!(valid_partial_path(&longest));
    assert!(!valid_partial_path(&format!("{longest}x")));
    assert!(valid_partial_path("partials/Folder_1/review-guide.md"));
    for name in [
        "a",
        "partials",
        "partials/",
        "partials2/txt",
        "partials/..",
        "partials//a",
        "/partials/file",
        "partials/C:/a",
        "partials/a/../b",
        "partials/.env",
        "partials/a.",
        "partials/Nul.txt",
        "partials/com1/x",
        "partials/a%252fb",
        "partials/a\0",
        "partials/a\\b",
        "partials/a b",
        "partials/a#b",
    ] {
        assert!(!valid_partial_path(name), "{name:?}");
    }
}

#[test]
fn counts_unique_references_across_steps_and_stops_oversized_expansion() {
    let mut yaml = "steps:\n  - prompt: [{include: partials/0}]\n  - prompt:\n".to_owned();
    for n in 0..MAX_PARTIALS {
        yaml.push_str(&format!("      - include: partials/{n}\n"));
    }
    assert_eq!(includes(&yaml).unwrap().len(), MAX_PARTIALS);
    yaml.push_str("      - include: partials/one-more\n");
    assert!(includes(&yaml).is_err());
    let large = "x".repeat(MAX_PROMPT_BYTES / 2);
    let prompt: Prompt =
        serde_yaml::from_str("[{include: partials/n}, {include: partials/n}]").unwrap();
    assert!(
        prompt
            .resolve(
                &BTreeMap::from([("partials/n".into(), &*large)]),
                &mut BTreeSet::new()
            )
            .is_err()
    );
    let limit: Prompt = serde_yaml::from_str("[{include: partials/n}]").unwrap();
    let exact = large.repeat(2);
    assert_eq!(
        limit
            .resolve(
                &BTreeMap::from([("partials/n".into(), &*exact)]),
                &mut BTreeSet::new()
            )
            .unwrap(),
        exact
    );
    let too_many = "steps:\n  - prompt:\n".to_owned() + &"      - text: x\n".repeat(1025);
    assert!(includes(&too_many).is_err());
}
