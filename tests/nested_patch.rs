//! Exercise the patch workflow in website/pages/guide/first-check.md.

use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::{TempDir, tempdir};

fn run(root: &Path, program: &str, args: &[&str]) -> Vec<u8> {
    let output = Command::new(program)
        .args(args)
        .current_dir(root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{program} {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

fn checkout() -> TempDir {
    let repo = tempdir().unwrap();
    let root = repo.path();
    run(root, "git", &["init", "--quiet"]);

    // Both paths must accept the patch, including the decoy at the root.
    // Let Git choose the checkout line endings before comparing raw bytes.
    fs::write(
        root.join("seed"),
        "# Getting Started\n\n[Setup](#Getting_Started)\n",
    )
    .unwrap();
    let blob = run(root, "git", &["hash-object", "-w", "seed"]);
    let id = std::str::from_utf8(&blob).unwrap().trim();
    for name in ["guide.md", "docs/guide.md"] {
        run(
            root,
            "git",
            &["update-index", "--add", "--cacheinfo", "100644", id, name],
        );
    }
    run(
        root,
        "git",
        &["checkout-index", "--", "guide.md", "docs/guide.md"],
    );
    repo
}

#[test]
fn applying_the_preview_from_docs_matches_direct_write_and_leaves_the_root_alone() {
    let preview = checkout();
    let direct = checkout();
    let root = preview.path();
    let guide = root.join("docs/guide.md");
    let decoy = root.join("guide.md");
    let before = fs::read(&guide).unwrap();
    assert_eq!(fs::read(&decoy).unwrap(), before);
    assert_eq!(
        fs::read(direct.path().join("docs/guide.md")).unwrap(),
        before
    );

    let binary = env!("CARGO_BIN_EXE_provenfix");
    let patch = run(root, binary, &["fix", "docs"]);
    assert!(!patch.is_empty());
    assert_eq!(fs::read(&guide).unwrap(), before);
    assert_eq!(fs::read(&decoy).unwrap(), before);
    fs::write(root.join("links.diff"), patch).unwrap();
    run(&root.join("docs"), "git", &["apply", "../links.diff"]);

    run(direct.path(), binary, &["fix", "--write", "docs"]);
    let written = fs::read(direct.path().join("docs/guide.md")).unwrap();
    let expected = std::str::from_utf8(&before)
        .unwrap()
        .replace("#Getting_Started", "#getting-started");
    assert_ne!(written, before);
    assert_eq!(written, expected.as_bytes());
    assert_eq!(fs::read(&guide).unwrap(), written);
    assert_eq!(fs::read(&decoy).unwrap(), before);
    assert_eq!(fs::read(direct.path().join("guide.md")).unwrap(), before);
}
