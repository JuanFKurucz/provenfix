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
        self.run_in("", program, args)
    }

    fn run_in(&self, folder: &str, program: &str, args: &[&str]) -> Output {
        Command::new(program)
            .args(args)
            .current_dir(self.0.path().join(folder))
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

    fn explain(&self, expected: i32, flags: &[&str]) -> String {
        let mut args = vec!["check", "--staged"];
        args.extend_from_slice(flags);
        let binary = env!("CARGO_BIN_EXE_provenfix");
        let plain = self.run(binary, &args);
        args.push("--explain");
        let explained = self.run(binary, &args);
        assert_eq!(plain.status.code(), Some(expected), "{plain:?}");
        assert_eq!(explained.status.code(), Some(expected), "{explained:?}");
        assert_eq!(plain.stdout, explained.stdout);
        String::from_utf8(explained.stderr).unwrap()
    }
}

#[test]
fn strict_check_allows_an_empty_index_but_flags_an_empty_working_tree() {
    let repo = Repo::new();
    let binary = env!("CARGO_BIN_EXE_provenfix");
    let staged = repo.run(binary, &["check", "--strict", "--staged"]);
    assert_eq!(staged.status.code(), Some(0), "{staged:?}");
    assert!(staged.stdout.is_empty());
    assert!(repo.check(0, &["--strict"]).is_empty());

    let tree = repo.run(binary, &["check", "--strict"]);
    assert_eq!(tree.status.code(), Some(3), "{tree:?}");
    assert!(String::from_utf8_lossy(&tree.stdout).contains("no documents found"));
}

#[test]
fn explain_distinguishes_no_changes_code_and_removed_targets() {
    let repo = Repo::new();
    let invalid = repo.run(env!("CARGO_BIN_EXE_provenfix"), &["check", "--explain"]);
    assert_eq!(invalid.status.code(), Some(2));
    assert!(repo.explain(0, &[]).contains("No staged changes."));
    repo.write("src/lib.rs", "fn example() {}\n");
    repo.git(&["add", "src/lib.rs"]);
    let code = repo.explain(0, &[]);
    assert!(code.contains("No added or modified regular"));
    assert!(!code.contains("--incoming"));
    repo.write("README.md", "[asset](logo.png)\n");
    repo.write("logo.png", "fixture");
    let initial = {
        repo.git(&["add", "."]);
        repo.explain(0, &["--incoming"])
    };
    assert!(initial.contains("incoming links: 0"));
    repo.commit();
    repo.git(&["rm", "--cached", "logo.png"]);
    let deleted = repo.explain(0, &[]);
    assert!(deleted.contains("Removed regular files: 1"));
    assert!(deleted.contains("--incoming"));
    let incoming = repo.explain(1, &["--incoming"]);
    assert!(incoming.contains("incoming links: 1"));
    assert!(!incoming.contains("--incoming"));
}

#[test]
fn explain_counts_renames_skips_and_partial_documents_without_names() {
    let repo = Repo::new();
    repo.write("private-name.md", "# Start\n");
    repo.commit();
    repo.git(&["mv", "private-name.md", "renamed.txt"]);
    let moved = repo.explain(0, &[]);
    assert!(moved.contains("Staged paths: 2"));
    assert!(moved.contains("Removed documents: 1"));
    assert!(!moved.contains("private-name") && !moved.contains("renamed"));
    repo.write("secret.MDX", "[go](missing.md)\n");
    repo.git(&["add", "secret.MDX"]);
    repo.write("secret.MDX", "# Fixed only on disk\n");
    let partial = repo.explain(1, &[]);
    assert!(partial.contains("Documents read: 1"));
    assert!(!partial.contains("secret") && !partial.contains("missing.md"));
    fs::write(repo.0.path().join("secret.MDX"), [0xff]).unwrap();
    repo.git(&["add", "secret.MDX"]);
    let skipped = repo.explain(3, &["--strict"]);
    assert!(skipped.contains("Documents read: 0. Skipped: 1."));
    assert!(skipped.contains("Coverage is incomplete"));
    assert!(!skipped.contains("No added"));
}

#[cfg(unix)]
#[test]
fn explain_recognizes_a_regular_file_replaced_by_a_symlink() {
    let repo = Repo::new();
    repo.write("old.md", "original");
    repo.commit();
    repo.git(&["rm", "old.md"]);
    std::os::unix::fs::symlink("example.md", repo.0.path().join("old.md")).unwrap();
    repo.git(&["add", "old.md"]);
    let output = repo.explain(0, &[]);
    assert!(output.contains("Removed documents: 1"));
    assert!(output.contains("Symlinks or submodules excluded: 1"));
    assert!(output.contains("--incoming"));
    repo.commit();
    repo.git(&["rm", "old.md"]);
    let deleted = repo.explain(0, &[]);
    assert!(deleted.contains("Symlinks or submodules excluded: 1"));
    assert!(deleted.contains("Removed regular files: 0"));
    assert!(!deleted.contains("--incoming"));
}

#[test]
fn a_command_in_a_folder_of_git_files_uses_no_other_index() {
    let repo = Repo::new();
    repo.write("a.md", "[x](missing.md)\n");
    repo.git(&["add", "a.md"]);
    repo.git(&["init", "-q", "--bare", "sub"]);
    repo.git(&["config", "-f", "sub/config", "core.bare", "false"]);
    repo.git(&["config", "-f", "sub/config", "core.worktree", "."]);
    let binary = env!("CARGO_BIN_EXE_provenfix");
    for args in [
        &["check", "--staged"][..],
        &["check", "--staged", "--incoming"],
        &["check", "--staged", "--explain"],
        &["install-hook"],
    ] {
        let out = repo.run_in("sub", binary, args);
        assert!(!out.status.success(), "{args:?}: {out:?}");
        let why = String::from_utf8_lossy(&out.stderr);
        assert!(why.contains("inside a Git working tree"), "{args:?}: {why}");
    }
    assert!(!repo.0.path().join("sub/hooks/pre-commit").exists());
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
fn a_staged_link_sees_a_myst_label_in_an_unchanged_page() {
    let repo = Repo::new();
    repo.write("rules.md", "(labels/size)=\n# Size\n");
    repo.commit();
    repo.write("guide.md", "[x](labels/size)\n");
    repo.git(&["add", "guide.md"]);
    repo.write("rules.md", "# Only on disk\n");

    for text in [repo.check(0, &[]), repo.check(3, &["--strict"])] {
        assert!(
            text.contains("UNVERIFIED guide.md:1\n  labels/size\n"),
            "{text}"
        );
        assert!(text.contains("MyST finds the label"), "{text}");
        assert!(text.contains("2 files, 1 links"), "{text}");
    }
}

#[test]
fn incoming_links_see_only_the_staged_myst_labels() {
    let repo = Repo::new();
    repo.write("rules.md", "(old)=\n# Before\n");
    repo.write(
        "guide.md",
        "[a](size)\n[b](missing)\n[c](old)\n[d](rules.md#before)\n",
    );
    // The bare links resolved to files in HEAD. The last link reads the old page.
    for name in ["size", "missing", "old"] {
        repo.write(name, "target");
    }
    repo.commit();
    repo.git(&["rm", "size", "missing", "old"]);
    repo.write("rules.md", "(size)=\n(rules.md#before)=\n# After\n");
    repo.git(&["add", "rules.md"]);
    repo.write("rules.md", "(old)=\n# Before\n");

    let text = repo.check(1, &["--strict"]);
    assert!(text.contains("UNVERIFIED guide.md:1\n  size\n"), "{text}");
    assert!(text.contains("BROKEN guide.md:2\n  missing\n"), "{text}");
    assert!(text.contains("BROKEN guide.md:3\n  old\n"), "{text}");
    assert!(
        text.contains("BROKEN guide.md:4\n  rules.md#before\n"),
        "{text}"
    );
    assert!(text.contains("0 fixable, 3 broken, 1 unverified"), "{text}");
}

#[test]
fn a_staged_myst_label_cannot_hide_a_broken_link_to_a_named_page() {
    let repo = Repo::new();
    repo.write("rules.md", "# Size\n");
    repo.commit();
    repo.write("guide.md", "[x](rules.md#gone)\n[y](foo#bar)\n");
    repo.write("labels.md", "(rules.md#gone)=\n(foo#bar)=\n");
    repo.git(&["add", "guide.md", "labels.md"]);

    let text = repo.check(1, &[]);
    assert!(
        text.contains("BROKEN guide.md:1\n  rules.md#gone\n"),
        "{text}"
    );
    // No file has this name, so only the label can be meant.
    assert!(
        text.contains("UNVERIFIED guide.md:2\n  foo#bar\n"),
        "{text}"
    );
}

#[test]
fn an_unchanged_myst_label_rules_out_a_staged_heading_repair() {
    let repo = Repo::new();
    repo.write("rules.md", "(size_rule)=\n# Other\n");
    repo.commit();
    repo.write("guide.md", "[x](#Size_Rule)\n\n## Size rule\n");
    repo.git(&["add", "guide.md"]);

    let text = repo.check(1, &[]);
    assert!(text.contains("BROKEN guide.md:1"), "{text}");
    assert!(text.contains("#size-rule may be right"), "{text}");
    assert!(!text.contains("FIX "), "{text}");
}

#[test]
fn incoming_omits_links_to_an_unchanged_oversized_target_but_strict_fails() {
    let repo = Repo::new();
    repo.write("a.md", "[x](big.md#start)\n");
    repo.write("big.md", &"x".repeat(2 * 1024 * 1024 + 1));
    repo.write("other.md", "# Before\n");
    repo.commit();
    repo.write("other.md", "# After\n");
    repo.git(&["add", "other.md"]);

    let plain = repo.check(0, &[]);
    let strict = repo.check(3, &["--strict"]);
    for text in [&plain, &strict] {
        assert!(!text.contains("a.md:1"), "{text}");
        assert!(
            text.contains("SKIPPED big.md\n  larger than 2 MiB"),
            "{text}"
        );
    }
    assert!(
        strict.contains("INCOMPLETE (--strict): 0 unverified, 0 blocked, 1 skipped"),
        "{strict}"
    );
}

#[test]
fn incoming_omits_a_link_when_the_second_candidate_is_skipped_in_the_staged_scan() {
    let repo = Repo::new();
    repo.write("a.md", "[x](b#start)\n");
    repo.write("b.md", "# Other\n");
    fs::write(repo.0.path().join("b.mdx"), [0xff]).unwrap();
    repo.commit();
    fs::write(repo.0.path().join("b.mdx"), [0xfe]).unwrap();
    repo.git(&["add", "b.mdx"]);

    let text = repo.check(3, &["--strict"]);
    assert!(text.contains("SKIPPED b.mdx"), "{text}");
    assert!(!text.contains("a.md:1"), "{text}");
}

#[test]
fn protected_staged_and_incoming_repairs_stay_broken() {
    let repo = Repo::new();
    repo.write("vendor/readme.md", "[x](../guide.md#set_up)\n");
    repo.write("guide.md", "# set_up\n");
    repo.commit();
    repo.write("guide.md", "# Set up\n");
    repo.write("NOTICE.md", "[x](guide.md#set_up)\n");
    repo.git(&["add", "."]);
    let staged = repo.run(env!("CARGO_BIN_EXE_provenfix"), &["check", "--staged"]);
    assert_eq!(staged.status.code(), Some(1));
    let text = String::from_utf8(staged.stdout).unwrap();
    assert!(text.contains("BROKEN NOTICE.md:1"), "{text}");
    assert!(text.contains("should be guide.md#set-up"), "{text}");
    assert!(text.contains("0 fixable, 1 broken"), "{text}");

    let incoming = repo.check(1, &[]);
    assert!(incoming.contains("BROKEN vendor/readme.md:1"), "{incoming}");
    assert!(
        incoming.contains("should be ../guide.md#set-up"),
        "{incoming}"
    );
    assert!(incoming.contains("0 fixable, 2 broken"), "{incoming}");
}

#[test]
fn incoming_reports_a_previously_working_link_to_a_now_oversized_target() {
    let repo = Repo::new();
    repo.write("a.md", "[x](big.md#start)\n");
    repo.write("big.md", "# Start\n");
    repo.commit();
    repo.write("big.md", &"x".repeat(2 * 1024 * 1024 + 1));
    repo.git(&["add", "big.md"]);

    for text in [repo.check(0, &[]), repo.check(3, &["--strict"])] {
        assert!(text.contains("SKIPPED big.md"), "{text}");
        assert!(
            text.contains("UNVERIFIED a.md:1\n  big.md#start\n  the target file cannot be read"),
            "{text}"
        );
    }
}

#[test]
fn incoming_reports_an_oversized_previous_target() {
    let repo = Repo::new();
    repo.write("a.md", "[x](b.md#start)\n");
    repo.write("b.md", &format!("# Start\n{}", "a".repeat(2 * 1024 * 1024)));
    repo.commit();
    repo.write("b.md", "# End\n");
    repo.git(&["add", "b.md"]);

    for text in [repo.check(0, &[]), repo.check(3, &["--strict"])] {
        assert!(text.contains("UNVERIFIED a.md:1\n  b.md#start"), "{text}");
        assert!(
            text.contains("state before the commit could not be read"),
            "{text}"
        );
    }
}

#[test]
fn incoming_distinguishes_an_unreadable_target_from_a_mkdocs_address() {
    let repo = Repo::new();
    repo.write("mkdocs.yml", "site_name: Test\n");
    repo.write("a.md", "[x](b#start)\n[y](c#start)\n");
    fs::write(repo.0.path().join("b.md"), [0xff]).unwrap();
    repo.write("c.md", "# Before\n");
    repo.commit();
    repo.git(&["rm", "b.md", "c.md"]);
    let text = repo.check(3, &["--strict"]);
    assert!(text.contains("UNVERIFIED a.md:1"), "{text}");
    assert!(!text.contains("a.md:2"), "{text}");
}

#[test]
fn incoming_omits_an_anchor_missing_in_both_versions() {
    let repo = Repo::new();
    repo.write("a.md", "[x](b.md#start)\n");
    repo.write("b.md", "# Before\n");
    repo.commit();
    repo.write("b.md", "# End\n");
    repo.git(&["add", "b.md"]);
    assert!(!repo.check(0, &["--strict"]).contains("a.md:1"));
}

#[test]
fn incoming_omits_a_working_link_even_if_the_previous_target_was_unreadable() {
    let repo = Repo::new();
    repo.write("a.md", "[x](b.md#start)\n");
    fs::write(repo.0.path().join("b.md"), [0xff]).unwrap();
    repo.commit();
    repo.write("b.md", "# Start\n");
    repo.git(&["add", "b.md"]);
    assert!(!repo.check(0, &["--strict"]).contains("a.md:1"));
}

#[cfg(unix)]
#[test]
fn incoming_omits_a_link_that_previously_targeted_a_symlink() {
    let repo = Repo::new();
    repo.write("a.md", "[x](b.md#start)\n");
    repo.write("other.md", "# Start\n");
    std::os::unix::fs::symlink("other.md", repo.0.path().join("b.md")).unwrap();
    repo.commit();
    repo.git(&["rm", "b.md"]);
    repo.write("b.md", "# End\n");
    repo.git(&["add", "b.md"]);
    assert!(!repo.check(0, &["--strict"]).contains("a.md:1"));
}

#[test]
fn incoming_never_repairs_a_link_with_an_unreadable_previous_candidate() {
    let repo = Repo::new();
    repo.write("a.md", "[x](b#Set_up)\n[y](b.mdx#start)\n");
    repo.write("b.md", "# Before\n");
    fs::write(repo.0.path().join("b.mdx"), [0xff]).unwrap();
    repo.commit();
    repo.git(&["rm", "b.mdx"]);
    repo.write("b.md", "# Set up\n");
    repo.git(&["add", "b.md"]);
    let text = repo.check(3, &["--strict"]);
    assert!(text.contains("UNVERIFIED a.md:1"), "{text}");
    assert!(text.contains("UNVERIFIED a.md:2"), "{text}");
    assert!(!text.contains("b#set-up"), "{text}");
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
    // The other page still has the anchor, so nobody can tell.
    assert!(repo.check(0, &[]).contains("UNVERIFIED index.md:1"));
    repo.check(3, &["--strict"]);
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

/// The index holds no text for a symbolic link or a submodule, but it is there.
#[test]
fn a_staged_link_to_a_symlink_or_submodule_is_not_broken() {
    let repo = Repo::new();
    repo.write("target", "AGENTS.md");
    let blob = String::from_utf8(repo.git(&["hash-object", "-w", "target"])).unwrap();
    let link = format!("120000,{},CLAUDE.md", blob.trim());
    repo.git(&["update-index", "--add", "--cacheinfo", &link]);
    let module = format!("160000,{},lib", "1".repeat(40));
    repo.git(&["update-index", "--add", "--cacheinfo", &module]);
    let deep = format!("160000,{},third/one", "1".repeat(40));
    repo.git(&["update-index", "--add", "--cacheinfo", &deep]);
    repo.write(
        "a.md",
        "[c](CLAUDE.md) [d](CLAUDE) [l](lib/README.md) [m](lib) [t](third/)\n",
    );
    repo.git(&["add", "a.md"]);
    let text = repo.check(0, &[]);
    // The folder that holds a submodule is there.
    assert_eq!(text.matches("UNVERIFIED a.md:1").count(), 4, "{text}");
    assert!(!text.contains("BROKEN"), "{text}");
    repo.write("a.md", "[c](CLAUDE.txt) [l](library/README.md)\n");
    repo.git(&["add", "a.md"]);
    repo.check(1, &[]);
}

#[test]
fn a_site_address_may_lead_to_a_symlink_in_the_index() {
    let repo = Repo::new();
    repo.write("mkdocs.yml", "site_name: Test\n");
    repo.write(
        "docs/a.md",
        "[x](../guide/)\n[y](../gone/)\n[a](../away/)\n[b](away.md)\n[c](../both/)\n",
    );
    repo.write("docs/both/index.md", "");
    repo.git(&["add", "mkdocs.yml", "docs"]);
    let outside = TempDir::new().unwrap();
    let target = outside.path().join("other.md");
    fs::write(&target, "").unwrap();
    let path = target.to_str().unwrap();
    for (name, to) in [("guide", "other.md"), ("away", path), ("both", path)] {
        repo.write("target", to);
        let blob = String::from_utf8(repo.git(&["hash-object", "-w", "target"])).unwrap();
        let link = format!("120000,{},docs/{name}.md", blob.trim());
        repo.git(&["update-index", "--add", "--cacheinfo", &link]);
    }
    let text = repo.check(1, &[]);
    assert!(text.contains("UNVERIFIED docs/a.md:1"), "{text}");
    assert!(text.contains("BROKEN docs/a.md:2"), "{text}");
    let why = "the Git index has a symbolic link or a submodule on this path";
    for (line, url) in [(3, "../away/"), (4, "away.md")] {
        assert!(
            text.contains(&format!("UNVERIFIED docs/a.md:{line}\n  {url}\n  {why}\n")),
            "{text}"
        );
    }
    assert!(
        text.replace('\\', "/")
            .contains("the address of docs/both/index.md on the site"),
        "{text}"
    );
    assert!(!text.contains("FIX "), "{text}");

    fs::remove_file(target).unwrap();
    assert_eq!(repo.check(1, &[]), text);
}

#[test]
fn unrelated_children_in_the_index_still_allow_repairs() {
    let repo = Repo::new();
    repo.write("x/a.md", "[x](./b#set_up)\n");
    repo.write("x/b.md", "## Set up\n");
    repo.write("x/a/other.md", "");
    repo.write("x/a/book.md", "");
    repo.write("x/a/c/b.njk", "");
    repo.git(&["add", "."]);
    repo.write("x/a/b.ipynb", "<a id=\"set_up\"></a>\n");
    let text = repo.check(1, &[]);
    assert!(text.contains("FIX x/a.md:1"), "{text}");
    assert!(text.contains("./b#set-up"), "{text}");
}

#[test]
fn a_staged_symlink_takes_precedence_over_an_added_extension() {
    let repo = Repo::new();
    repo.write("target", "other.md");
    let blob = String::from_utf8(repo.git(&["hash-object", "-w", "target"])).unwrap();
    let link = format!("120000,{},guide", blob.trim());
    repo.git(&["update-index", "--add", "--cacheinfo", &link]);
    repo.write("a.md", "[x](guide#Set_up)\n");
    repo.write("guide.md", "## Set up\n");
    repo.write("other.md", "## Set_up\n");
    repo.git(&["add", "a.md", "guide.md", "other.md"]);
    let text = repo.check(0, &[]);
    assert!(text.contains("UNVERIFIED a.md:1"), "{text}");
    assert!(text.contains("symbolic link"), "{text}");
    assert!(!text.contains("guide#set-up"), "{text}");
}

#[test]
fn staged_gitignore_rules_excuse_a_file_that_a_build_makes() {
    let repo = Repo::new();
    repo.write(".gitignore", "out/\n");
    repo.write("docs/a.md", "[x](../out/made.md)\n");
    repo.git(&["add", "."]);
    // Only the staged rules count.
    repo.write(".gitignore", "nothing\n");
    let text = repo.check(0, &[]);
    assert!(text.contains("UNVERIFIED docs/a.md:1"), "{text}");
    assert!(text.contains(".gitignore excludes"), "{text}");

    // A file that was committed in spite of the rule is not made by a build.
    repo.write(".gitignore", "out/\n");
    repo.write("out/kept.md", "# Kept\n");
    repo.write("docs/a.md", "[x](../out/kept.md)\n");
    repo.git(&["add", "-f", ".gitignore", "docs", "out/kept.md"]);
    repo.git(&[
        "-c",
        "user.name=test",
        "-c",
        "user.email=test@example.invalid",
        "commit",
        "-qm",
        "baseline",
    ]);
    repo.git(&["rm", "-q", "out/kept.md"]);
    let text = repo.check(1, &[]);
    assert!(text.contains("BROKEN docs/a.md:1"), "{text}");
}

/// A repair that is not certain does not block a commit, but it is listed.
#[test]
fn an_uncertain_repair_of_an_unchanged_page_is_listed() {
    let repo = Repo::new();
    repo.write("a.md", "[x](b.md#set-up-now)\n");
    repo.write("b.md", "<br>\n\n## Set up now\n");
    repo.commit();
    repo.write("b.md", "<br>\n\n## Setup now\n");
    repo.git(&["add", "b.md"]);
    let text = repo.check(0, &[]);
    assert!(text.contains("UNVERIFIED a.md:1"), "{text}");
    assert!(text.contains("(1 uncertain repairs)"), "{text}");
    repo.check(3, &["--strict"]);
}

#[test]
fn incoming_names_the_new_path_of_a_file_moved_without_a_change() {
    let repo = Repo::new();
    repo.write("docs/start.md", "[guide](guide.md#intro)\n");
    repo.write("index.md", "[guide](docs/guide.md)\n");
    repo.write("api/deep/page.md", "[guide](../../docs/guide.md)\n");
    repo.write("edited.md", "[guide](docs/guide.md)\n");
    repo.write("docs/guide.md", "# Intro\n");
    repo.commit();
    let blob = String::from_utf8(repo.git(&["rev-parse", "HEAD:docs/guide.md"])).unwrap();
    let blob = &blob[..12];
    fs::create_dir(repo.0.path().join("docs/new`er")).unwrap();
    repo.git(&["mv", "docs/guide.md", "docs/new`er/moved.md"]);
    repo.write("edited.md", "[guide](docs/guide.md)\n\nMore.\n");
    repo.git(&["add", "edited.md"]);
    let before = repo.git(&["write-tree"]);
    let text = repo.check(1, &[]);
    for (page, url, new) in [
        ("docs/start.md", "guide.md#intro", "new'er/moved.md"),
        ("index.md", "docs/guide.md", "docs/new'er/moved.md"),
        (
            "api/deep/page.md",
            "../../docs/guide.md",
            "../../docs/new'er/moved.md",
        ),
        ("edited.md", "docs/guide.md", "docs/new'er/moved.md"),
    ] {
        let finding = format!(
            "BROKEN {page}:1\n  {url}\n  file not found; the same content is now at {new} \
             (Git blob {blob} of docs/guide.md in the last commit)\n"
        );
        assert!(text.contains(&finding), "{text}");
    }
    assert!(text.contains("0 fixable, 4 broken"), "{text}");
    assert_eq!(before, repo.git(&["write-tree"]));
}

#[test]
fn incoming_names_no_new_path_without_proof() {
    // The old content, then what is staged in place of docs/guide.md.
    type Stage = fn(&Repo);
    let moved: Stage = |repo| {
        repo.git(&["mv", "docs/guide.md", "docs/moved.md"]);
    };
    let cases: [(&str, &str, Stage); 7] = [
        ("two new files", "# Intro\n", |repo| {
            repo.git(&["mv", "docs/guide.md", "docs/moved.md"]);
            repo.write("docs/copy.md", "# Intro\n");
            repo.git(&["add", "docs/copy.md"]);
        }),
        ("changed content", "# Intro\n", |repo| {
            repo.git(&["mv", "docs/guide.md", "docs/moved.md"]);
            repo.write("docs/moved.md", "# Intro\nMore.\n");
            repo.git(&["add", "docs/moved.md"]);
        }),
        ("empty", "", moved),
        ("only space", "\n", moved),
        ("content that another file has", "# Same\n", moved),
        ("symlink", "# Intro\n", |repo| {
            stage_other(repo, "120000");
        }),
        ("submodule", "# Intro\n", |repo| {
            stage_other(repo, "160000");
        }),
    ];
    for (case, content, stage) in cases {
        let repo = Repo::new();
        repo.write("docs/start.md", "[guide](guide.md)\n");
        repo.write("docs/guide.md", content);
        repo.write("same.md", "# Same\n");
        repo.commit();
        stage(&repo);
        let text = repo.check(1, &[]);
        assert!(
            text.contains("BROKEN docs/start.md:1\n  guide.md\n  file not found\n"),
            "{case}: {text}"
        );
    }
}

/// Moves docs/guide.md to an index entry that is not a regular file.
fn stage_other(repo: &Repo, mode: &str) {
    let blob = String::from_utf8(repo.git(&["rev-parse", "HEAD:docs/guide.md"])).unwrap();
    let entry = format!("{mode},{},docs/moved.md", blob.trim());
    repo.git(&["rm", "-q", "docs/guide.md"]);
    repo.git(&["update-index", "--add", "--cacheinfo", &entry]);
}
