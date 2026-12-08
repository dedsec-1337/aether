//! End-to-end semantic search through the real binary.
#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn aether(data: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_aether"))
        .arg("--data")
        .arg(data)
        .args(args)
        .output()
        .unwrap()
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

#[test]
fn embed_search_similar_and_tags() {
    let data = tempfile::tempdir().unwrap();
    let tree = tempfile::tempdir().unwrap();
    let t = tree.path();
    fs::write(
        t.join("rust_notes.md"),
        "cargo builds rust crates; cargo test runs rust tests; cargo clippy checks rust code",
    )
    .unwrap();
    fs::write(
        t.join("ci_setup.md"),
        "continuous integration runs cargo and rust checks for the workspace",
    )
    .unwrap();
    fs::write(
        t.join("pancakes.txt"),
        "whisk eggs milk and flour then fry the pancakes in butter",
    )
    .unwrap();

    let o = aether(data.path(), &["embed", t.to_str().unwrap()]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(out(&o).contains("embedded 3"), "{}", out(&o));

    // Again: nothing to do.
    assert!(out(&aether(data.path(), &["embed", t.to_str().unwrap()])).contains("embedded 0  unchanged 3"));

    let found = out(&aether(
        data.path(),
        &["search", "how", "to", "compile", "a", "rust", "crate"],
    ));
    assert!(found.lines().next().unwrap().contains("rust_notes.md"), "{found}");
    let found = out(&aether(
        data.path(),
        &["search", "breakfast", "with", "eggs", "and", "flour"],
    ));
    assert!(found.lines().next().unwrap().contains("pancakes.txt"), "{found}");

    let similar = out(&aether(
        data.path(),
        &["similar", t.join("rust_notes.md").to_str().unwrap(), "-k", "2"],
    ));
    assert!(similar.lines().next().unwrap().contains("ci_setup.md"), "{similar}");
    assert!(
        !similar.contains("rust_notes.md"),
        "a file is not similar to itself in the results"
    );

    let notes = t.join("rust_notes.md");
    assert!(aether(data.path(), &["tag", notes.to_str().unwrap(), "project-x"])
        .status
        .success());
    let tags = out(&aether(data.path(), &["tags", notes.to_str().unwrap()]));
    assert!(
        tags.lines().next().unwrap().contains("project-x") && tags.contains("document"),
        "{tags}"
    );
}

#[test]
fn switching_the_layer_off_is_respected_and_unembedded_files_are_explained() {
    let data = tempfile::tempdir().unwrap();
    let tree = tempfile::tempdir().unwrap();
    fs::write(tree.path().join("a.txt"), "x").unwrap();
    fs::write(data.path().join("settings.toml"), "[semantic]\nenabled = false\n").unwrap();
    let o = aether(data.path(), &["embed", tree.path().to_str().unwrap()]);
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("switched off"));

    let o = aether(data.path(), &["similar", tree.path().join("a.txt").to_str().unwrap()]);
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("has not been embedded"));
}
