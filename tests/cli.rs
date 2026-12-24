//! Strict check and preview behavior on local documents.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::TempDir;

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_provenfix"))
        .args(args)
        .current_dir(root)
        .env_remove("GITHUB_TOKEN")
        .output()
        .unwrap()
}

#[test]
fn strict_check_reports_each_kind_of_incomplete_scan() {
    for (content, label, counts) in [
        (
            &b"\xff"[..],
            "SKIPPED",
            "0 unverified, 0 blocked, 1 skipped",
        ),
        (
            &b"[generated](guide.html)"[..],
            "UNVERIFIED",
            "1 unverified, 0 blocked, 0 skipped",
        ),
        (
            &b"[private](https://127.0.0.1/)"[..],
            "BLOCKED",
            "0 unverified, 1 blocked, 0 skipped",
        ),
    ] {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("doc.md"), content).unwrap();
        let default = run(dir.path(), &["check"]);
        assert_eq!(default.status.code(), Some(0));
        assert!(!String::from_utf8_lossy(&default.stdout).contains("INCOMPLETE"));
        let strict = run(dir.path(), &["check", "--strict"]);
        assert_eq!(strict.status.code(), Some(3));
        let text = String::from_utf8(strict.stdout).unwrap();
        assert!(text.contains(label), "{text}");
        assert!(text.contains(&format!("INCOMPLETE (--strict): {counts}")));
        assert_eq!(fs::read(dir.path().join("doc.md")).unwrap(), content);
    }
}

#[test]
fn strict_check_preserves_clean_and_broken_exit_codes() {
    let dir = TempDir::new().unwrap();
    let check = || run(dir.path(), &["check", "--strict"]);
    fs::write(dir.path().join("ok.md"), "# Fine\n").unwrap();
    assert_eq!(check().status.code(), Some(0));
    fs::write(dir.path().join("big.md"), vec![b'a'; 2 * 1024 * 1024 + 1]).unwrap();
    assert_eq!(check().status.code(), Some(3));
    fs::write(dir.path().join("bad.md"), "[missing](missing.md)").unwrap();
    let mixed = check();
    assert_eq!(mixed.status.code(), Some(1));
    let text = String::from_utf8(mixed.stdout).unwrap();
    assert!(
        text.contains("BROKEN") && text.contains("INCOMPLETE"),
        "{text}"
    );
}

#[cfg(unix)]
#[test]
fn preview_patch_preserves_literal_filenames() {
    let original = b"# One Two\n\n[x](#One_Two)\n";
    let files = [
        "docs/back\\slash.md",
        "docs/with\ttab.md",
        "docs/two\nlines.md",
        "docs/a \"café\".md",
    ];
    let preview = TempDir::new().unwrap();
    let direct = TempDir::new().unwrap();
    for dir in [&preview, &direct] {
        fs::create_dir(dir.path().join("docs")).unwrap();
        for name in files {
            fs::write(dir.path().join(name), original).unwrap();
        }
    }

    let dry = run(preview.path(), &["fix", "--dry-run"]);
    assert!(
        dry.status.success(),
        "{}",
        String::from_utf8_lossy(&dry.stderr)
    );
    for name in files {
        assert_eq!(fs::read(preview.path().join(name)).unwrap(), original);
    }

    // The old preview header pointed here after converting a literal backslash.
    let nested = preview.path().join("docs/back/slash.md");
    fs::create_dir_all(nested.parent().unwrap()).unwrap();
    fs::write(&nested, original).unwrap();
    fs::write(preview.path().join("preview.patch"), dry.stdout).unwrap();
    let applied = Command::new("git")
        .args(["apply", "preview.patch"])
        .current_dir(preview.path())
        .output()
        .unwrap();
    assert!(
        applied.status.success(),
        "git apply failed: {}",
        String::from_utf8_lossy(&applied.stderr)
    );

    let repaired = run(direct.path(), &["fix", "--write"]);
    assert!(
        repaired.status.success(),
        "{}",
        String::from_utf8_lossy(&repaired.stderr)
    );
    for name in files {
        let expected = fs::read(direct.path().join(name)).unwrap();
        assert_eq!(expected.as_slice(), b"# One Two\n\n[x](#one-two)\n");
        assert_eq!(fs::read(preview.path().join(name)).unwrap(), expected);
    }
    assert_eq!(fs::read(nested).unwrap(), original);
}

/// `similar` ends a line at a lone carriage return and Git does not.
#[test]
fn the_patch_of_a_line_with_a_carriage_return_applies() {
    let dir = TempDir::new().unwrap();
    let source = "# One Two\n\nold line\rstill the same git line\n[x](#One_Two)\r\nend";
    fs::write(dir.path().join("a.md"), source).unwrap();
    let preview = run(dir.path(), &["fix"]);
    fs::write(dir.path().join("p.diff"), &preview.stdout).unwrap();
    let applied = Command::new("git")
        .args(["-c", "core.autocrlf=false", "apply", "p.diff"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(applied.status.success(), "{applied:?}");
    let after = fs::read_to_string(dir.path().join("a.md")).unwrap();
    assert_eq!(after, source.replace("#One_Two", "#one-two"));
}

/// What was found and why must not get lost when a document cannot be written.
#[test]
fn a_failed_write_still_shows_the_report() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("a.md");
    fs::write(&path, "# One Two\n\n[x](#One_Two)\n").unwrap();
    let mut access = fs::metadata(&path).unwrap().permissions();
    access.set_readonly(true);
    fs::set_permissions(&path, access).unwrap();
    let out = run(dir.path(), &["fix", "--write"]);
    assert_eq!(out.status.code(), Some(2));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("FIX a.md:3") && text.contains("same letters"),
        "{text}"
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("nothing written"));
}
