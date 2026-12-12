//! Git snapshots for offline incoming-link checks.

use std::fs;
use std::process::{Command, Output};
use tempfile::TempDir;

struct Repo(TempDir);

impl Repo {
    fn new() -> Self {
        let repo = Self(TempDir::new().unwrap());
        repo.git(&["init", "-q", "-b", "main"]);
        repo
    }

    fn run(&self, program: &str, args: &[&str]) -> Output {
        Command::new(program)
            .args(args)
            .current_dir(self.0.path())
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_CONFIG_GLOBAL")
            .env("HOME", self.0.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_ALLOW_PROTOCOL", "file")
            .output()
            .unwrap()
    }

    fn git(&self, args: &[&str]) -> Vec<u8> {
        let output = self.run("git", args);
        assert!(output.status.success(), "{output:?}");
        output.stdout
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.0.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn commit(&self) {
        self.git(&["add", "--all"]);
        self.git(&[
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "baseline",
        ]);
    }

    fn check(&self, code: i32, extra: &[&str]) -> String {
        let mut args = vec!["check", "--staged", "--incoming"];
        args.extend_from_slice(extra);
        let out = self.run(env!("CARGO_BIN_EXE_provenfix"), &args);
        assert_eq!(out.status.code(), Some(code), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    }
}

#[test]
fn incoming_flags_only_new_failures_on_deletion_or_move() {
    let repo = Repo::new();
    repo.write(
        "docs/start.md",
        "[old](absent.md)\n[guide](guide.md)\n[img](../images/logo.png?raw=1)\n",
    );
    repo.write("docs/guide.md", "# Intro\n");
    repo.write("images/logo.png", "placeholder");
    repo.commit();
    repo.git(&["mv", "docs/guide.md", "docs/moved.md"]);
    repo.git(&["rm", "--cached", "images/logo.png"]);
    // The old path still exists on disk and the referrer has unstaged edits.
    repo.write("docs/guide.md", "# Untracked\n");
    repo.write("docs/start.md", "No links here.\n");
    let before = repo.git(&["write-tree"]);
    let text = repo.check(1, &[]);
    assert!(text.contains("BROKEN docs/start.md:2"), "{text}");
    assert!(text.contains("BROKEN docs/start.md:3"), "{text}");
    assert!(!text.contains("absent.md"), "{text}");
    repo.check(0, &["--allow", "guide.md", "--allow", "../images/"]);
    assert_eq!(before, repo.git(&["write-tree"]));
}

#[test]
fn incoming_compares_anchors_to_head_and_keeps_normal_staged_findings() {
    let repo = Repo::new();
    repo.write(
        "index.md",
        "[a](guide#first)\n[b](guide#before)\n[c](guide#never)\n",
    );
    repo.write("guide.mdx", "# First\n\n# Before\n");
    repo.commit();
    repo.write("guide.mdx", "# First\n\n# After\n\n[bad](missing.md)\n");
    repo.git(&["add", "guide.mdx"]);
    repo.write("guide.mdx", "# First\n\n# Before\n");
    let text = repo.check(1, &[]);
    assert!(text.contains("BROKEN index.md:2"), "{text}");
    assert!(text.contains("BROKEN guide.mdx:5"), "{text}");
    assert!(
        !text.contains("index.md:1") && !text.contains("never"),
        "{text}"
    );
}

#[test]
fn incoming_has_no_baseline_on_first_commit_and_ignores_unrelated_changes() {
    let repo = Repo::new();
    repo.write("intro.md", "[broken](missing.md)\n");
    repo.git(&["add", "intro.md"]);
    assert!(repo.check(1, &[]).contains("BROKEN intro.md:1"));
    repo.commit();
    assert!(repo.check(0, &[]).is_empty());
    repo.write("other.txt", "text\n");
    repo.git(&["add", "other.txt"]);
    assert!(repo.check(0, &[]).is_empty());
}

#[test]
fn added_markdown_can_shadow_a_previously_valid_target() {
    let repo = Repo::new();
    repo.write("index.md", "[guide](guide#before)\n");
    repo.write("guide.mdx", "# Before\n");
    repo.commit();
    repo.write("guide.md", "# After\n");
    repo.git(&["add", "guide.md"]);
    assert!(repo.check(1, &[]).contains("BROKEN index.md:1"));
}

#[test]
fn mode_only_changes_still_check_the_staged_document() {
    let repo = Repo::new();
    repo.write("index.md", "[missing](absent.md)\n");
    repo.commit();
    repo.git(&["update-index", "--chmod=+x", "index.md"]);
    assert!(repo.check(1, &[]).contains("BROKEN index.md:1"));
}

#[test]
fn oversized_blob_does_not_desynchronise_following_reads() {
    let repo = Repo::new();
    repo.write("a.md", &"x".repeat(2 * 1024 * 1024 + 1));
    repo.write("b.md", "# Good\n");
    repo.write("c.md", "[good](b.md#good)\n[missing](absent.md)\n");
    repo.git(&["add", "--all"]);
    let text = repo.check(1, &["--strict"]);
    assert!(text.contains("SKIPPED a.md"), "{text}");
    assert!(text.contains("BROKEN c.md:2"), "{text}");
    assert!(!text.contains("BROKEN c.md:1"), "{text}");
}
