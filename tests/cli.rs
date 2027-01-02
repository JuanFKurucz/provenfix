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
fn check_warns_when_the_working_tree_has_no_documents() {
    let dir = TempDir::new().unwrap();
    for ignored in [false, true] {
        if ignored {
            fs::write(dir.path().join(".ignore"), "doc.md\n").unwrap();
            fs::write(dir.path().join("doc.md"), "# Ignored\n").unwrap();
        }
        let plain = run(dir.path(), &["check"]);
        assert_eq!(plain.status.code(), Some(0));
        let text = String::from_utf8(plain.stdout).unwrap();
        assert!(text.contains("WARNING: no documents found"), "{text}");

        let strict = run(dir.path(), &["check", "--strict"]);
        assert_eq!(strict.status.code(), Some(3));
        let text = String::from_utf8(strict.stdout).unwrap();
        assert!(
            text.contains("INCOMPLETE (--strict): no documents found"),
            "{text}"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_skipped_ignore_file_does_not_count_as_a_document() {
    let dir = TempDir::new().unwrap();
    let root = dir.path().join("docs");
    fs::create_dir(&root).unwrap();
    fs::write(dir.path().join("rules"), "*.md\n").unwrap();
    std::os::unix::fs::symlink("../rules", root.join(".ignore")).unwrap();

    let strict = run(&root, &["check", "--strict"]);
    assert_eq!(strict.status.code(), Some(3));
    let text = String::from_utf8(strict.stdout).unwrap();
    assert!(text.contains("SKIPPED .ignore"), "{text}");
    assert!(text.contains("no documents found"), "{text}");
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
            &b"[no scheme](//docs.rs/page)"[..],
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
        assert!(!text.contains("no documents found"), "{text}");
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

#[test]
fn strict_check_reads_an_address_on_two_lines_of_a_quote() {
    for (open, line) in [("", "> "), ("> ", "> > "), ("<div>\n> ", ">")] {
        for (half, code) in [("gone", 1), ("real", 0)] {
            let page = format!("> {open}<a href=\"{half}\n{line}.md\">x</a>\n");
            for page in [page.clone(), page.replace('\n', "\r\n")] {
                let dir = TempDir::new().unwrap();
                fs::write(dir.path().join("a.md"), &page).unwrap();
                fs::write(dir.path().join("real.md"), "# Real\n").unwrap();
                let check = run(dir.path(), &["check", "--strict"]);
                let text = String::from_utf8(check.stdout).unwrap();
                assert_eq!(check.status.code(), Some(code), "{page}{text}");
                assert_eq!(text.contains("gone.md"), code == 1, "{page}{text}");
                // The address is not written like that, so nothing is changed.
                run(dir.path(), &["fix", "--write"]);
                let after = fs::read_to_string(dir.path().join("a.md")).unwrap();
                assert_eq!(after, page);
            }
        }
    }
}

#[test]
fn an_escaped_anchor_needs_a_manual_correction() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("a.md");
    let original = b"[x](#Set\\_up)\n\n## Set up\n";
    fs::write(&path, original).unwrap();

    let check = run(dir.path(), &["check"]);
    assert_eq!(check.status.code(), Some(1));
    let text = String::from_utf8(check.stdout).unwrap();
    assert!(text.contains("BROKEN a.md:1"), "{text}");
    assert!(
        text.contains("should be #set-up") && text.contains("edit by hand"),
        "{text}"
    );

    let dry = run(dir.path(), &["fix", "--dry-run"]);
    assert!(dry.status.success());
    assert!(dry.stdout.is_empty());
    assert!(run(dir.path(), &["fix", "--write"]).status.success());
    assert_eq!(fs::read(path).unwrap(), original);
}

#[test]
fn protected_links_are_reported_without_a_patch_or_a_write() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("licence.md");
    let original = b"[x](#Set_up)\n\n## Set up\n";
    fs::write(&path, original).unwrap();

    let check = run(dir.path(), &["check"]);
    assert_eq!(check.status.code(), Some(1));
    let text = String::from_utf8(check.stdout).unwrap();
    assert!(text.contains("BROKEN licence.md:1"), "{text}");
    assert!(
        text.contains("should be #set-up") && text.contains("edit by hand"),
        "{text}"
    );
    assert!(text.contains("0 fixable, 1 broken"), "{text}");
    for args in [&["fix"][..], &["fix", "--dry-run"]] {
        let preview = run(dir.path(), args);
        assert!(preview.status.success());
        assert!(preview.stdout.is_empty());
        assert_eq!(preview.stderr, text.as_bytes());
    }
    let write = run(dir.path(), &["fix", "--write"]);
    assert!(write.status.success());
    assert_eq!(write.stdout, text.as_bytes());
    assert_eq!(fs::read(path).unwrap(), original);
}

#[cfg(unix)]
#[test]
fn reports_keep_a_backslash_that_is_part_of_a_name() {
    let dir = TempDir::new().unwrap();
    fs::create_dir(dir.path().join("docs")).unwrap();
    for name in ["docs/a.md", "docs\\a.md"] {
        fs::write(dir.path().join(name), "# One Two\n\n[x](#One_Two)\n").unwrap();
    }
    for name in ["docs/bad.md", "docs\\bad.md"] {
        fs::write(dir.path().join(name), b"\xff\n").unwrap();
    }
    let output = run(dir.path(), &["check"]);
    let text = String::from_utf8(output.stdout).unwrap();
    for line in [
        "FIX docs/a.md:3\n",
        "FIX docs\\a.md:3\n",
        "SKIPPED docs/bad.md\n",
        "SKIPPED docs\\bad.md\n",
    ] {
        assert_eq!(text.matches(line).count(), 1, "{line}{text}");
    }
    let preview = run(dir.path(), &["fix", "--dry-run"]);
    let patch = String::from_utf8(preview.stdout).unwrap();
    assert!(patch.contains("+++ b/docs/a.md\n"), "{patch}");
    assert!(patch.contains(r#"+++ "b/docs\\a.md""#), "{patch}");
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

#[test]
fn the_readme_and_the_website_list_the_same_exit_codes() {
    let rows = |text: &'static str| -> Vec<_> {
        let table = text.lines().map(str::trim_end);
        let table = table.skip_while(|l| !l.starts_with("| Command | 0 |"));
        table.take_while(|l| l.starts_with('|')).collect()
    };
    let website = rows(include_str!("../website/pages/reference/exit-codes.md"));
    assert_eq!(website.len(), 7);
    assert_eq!(rows(include_str!("../README.md")), website);
}

/// The steps of website/pages/guide/first-check.md.
#[test]
fn a_saved_patch_applies_from_the_checked_folder() {
    let original = "# One Two\n\n[x](#One_Two)\n";
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let git = |folder: &Path, args: &[&str]| {
        let out = Command::new("git")
            .args(["-c", "core.autocrlf=false"])
            .args(["-c", "user.name=test", "-c", "user.email=test@example.com"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(folder)
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "git {args:?}: {error}");
        String::from_utf8(out.stdout).unwrap()
    };
    let docs = root.join("docs");
    fs::create_dir(&docs).unwrap();
    fs::write(root.join("guide.md"), original).unwrap();
    fs::write(docs.join("guide.md"), original).unwrap();
    git(root, &["init", "-q"]);
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "docs"]);

    let preview = run(root, &["fix", "docs"]);
    assert_eq!(preview.status.code(), Some(0));
    fs::write(root.join("links.diff"), preview.stdout).unwrap();
    assert_eq!(git(root, &["diff"]), "");

    git(&docs, &["apply", "../links.diff"]);
    let repaired = fs::read(docs.join("guide.md")).unwrap();
    assert_eq!(repaired, b"# One Two\n\n[x](#one-two)\n");
    assert_eq!(fs::read_to_string(root.join("guide.md")).unwrap(), original);
    assert_eq!(git(root, &["diff", "--name-only"]), "docs/guide.md\n");

    // A second copy, written directly, ends with the same bytes.
    let direct = TempDir::new().unwrap();
    fs::create_dir(direct.path().join("docs")).unwrap();
    fs::write(direct.path().join("guide.md"), original).unwrap();
    fs::write(direct.path().join("docs/guide.md"), original).unwrap();
    let write = run(direct.path(), &["fix", "--write", "docs"]);
    assert_eq!(write.status.code(), Some(0));
    assert_eq!(
        fs::read(direct.path().join("docs/guide.md")).unwrap(),
        repaired
    );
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
