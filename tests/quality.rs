//! End-to-end checks for quality reports and exit codes on synthetic trees.

#[cfg(test)]
mod tests {
    use serde_json::Value;
    use std::env;
    use std::fs;
    use std::path::Path;
    use std::process::Command;
    use tempfile::TempDir;

    const GAP: &str = "# Overview\n\n### Detail\n";
    const INVALID: &str = "{\n  \"fixture\": ]\n}\n";

    fn isolated(root: &Path, program: &str) -> Command {
        let mut cmd = Command::new(program);
        cmd.current_dir(root).env_clear();
        for key in ["PATH", "SystemRoot"] {
            if let Some(value) = env::var_os(key) {
                cmd.env(key, value);
            }
        }
        cmd.env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "")
            .env("GIT_CEILING_DIRECTORIES", root.parent().unwrap());
        cmd
    }

    fn quality(root: &Path, args: &[&str], expected: i32) -> String {
        let output = isolated(root, env!("CARGO_BIN_EXE_provenfix"))
            .arg("quality")
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(expected), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    /// The rules in it are not used, and its text is not shown.
    #[cfg(unix)]
    #[test]
    fn an_ignore_file_behind_a_link_out_of_the_folder_is_skipped() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("repo/docs");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir(dir.path().join("repo/.git")).unwrap();
        fs::write(dir.path().join("rules"), "a.md\n[z-a]do-not-show\n").unwrap();
        fs::write(root.join("a.md"), "# A\n").unwrap();
        for (target, link) in [
            ("../rules", "repo/.gitignore"),
            ("../../rules", "repo/docs/.ignore"),
        ] {
            std::os::unix::fs::symlink(target, dir.path().join(link)).unwrap();
        }
        let output = isolated(&root, env!("CARGO_BIN_EXE_provenfix"))
            .arg("quality")
            .output()
            .unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        assert_eq!(text, "1 files, 0 errors, 0 warnings, 2 skipped\n");
        assert_eq!(String::from_utf8(output.stderr).unwrap(), "");
    }

    #[test]
    fn default_text_and_warning_threshold_respect_the_scan_root() {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("docs")).unwrap();
        fs::write(root.join("docs/guide.md"), GAP).unwrap();
        fs::write(root.join("outside.json"), INVALID).unwrap();

        let text = quality(root, &["docs"], 0);
        assert!(text.contains("guide.md") && text.contains("HDG001"));
        assert!(!text.contains("outside.json"));
        let strict = quality(
            root,
            &["docs", "--format", "text", "--fail-on", "warning"],
            1,
        );
        assert!(strict.contains("HDG001"));
        assert_eq!(fs::read_to_string(root.join("docs/guide.md")).unwrap(), GAP);
        fs::write(root.join("docs/guide.md"), "# Overview\n\n## Detail\n").unwrap();
        quality(root, &["docs", "--fail-on", "warning"], 0);
    }

    #[test]
    fn json_is_stable_and_filters_apply_before_counting_and_failing() {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        fs::write(root.join("z.json"), INVALID).unwrap();
        fs::write(root.join("a.md"), format!("{GAP}\n# Appendix\n")).unwrap();
        let unfiltered = quality(root, &[], 1);
        assert!(unfiltered.contains("HDG003"));
        let args = ["--format", "json", "--only", "JSON", "--only", "HDG001"];
        let stdout = quality(root, &args, 1);
        assert_eq!(quality(root, &args, 1), stdout);
        let report: Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(report["files"], 2);
        assert_eq!(report["skipped"], 0);
        assert_eq!(report["errors"], 1);
        assert_eq!(report["warnings"], 1);
        let issues = report["issues"].as_array().unwrap();
        assert_eq!(issues.len(), 2);
        assert_eq!(issues[0]["path"], "a.md");
        assert_eq!(issues[0]["line"], 3);
        assert_eq!(issues[0]["severity"], "warning");
        assert_eq!(issues[0]["code"], "HDG001");
        assert_eq!(issues[1]["path"], "z.json");
        assert_eq!(issues[1]["line"], 2);
        assert_eq!(issues[1]["severity"], "error");
        assert!(issues[1]["code"].as_str().unwrap().starts_with("JSON"));
        for issue in issues {
            assert!(!issue["message"].as_str().unwrap().is_empty());
        }

        let filtered = quality(root, &["--format", "json", "--only", "HDG001"], 0);
        let report: Value = serde_json::from_str(&filtered).unwrap();
        assert_eq!(report["errors"], 0);
        assert_eq!(report["warnings"], 1);
        assert_eq!(report["issues"].as_array().unwrap(), &issues[..1]);
    }

    #[test]
    fn scanning_a_subdirectory_preserves_test_and_editor_context() {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("tests")).unwrap();
        fs::create_dir(root.join(".vscode")).unwrap();
        fs::write(root.join("tests/cart.js"), "test.only('cart', run)\n").unwrap();
        fs::write(root.join(".vscode/settings.json"), "// allowed\n{}\n").unwrap();
        let text = quality(root, &["tests"], 1);
        assert!(text.contains("TST001 cart.js:1"));
        quality(root, &[".vscode"], 0);
        let text = quality(root, &["."], 1);
        assert!(text.contains("TST001 tests/cart.js:1"));
        assert!(!text.contains("JSON001"));
    }

    #[test]
    fn each_advertised_rule_is_reachable_from_the_cli() {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        let examples = [
            ("checkout.spec.ts", "test.only('demo', () => {})\n"),
            ("app.rs", "fn main(){dbg!(1); todo!(); unimplemented!()}\n"),
            ("data.jsonl", "{\"a\":1,\"a\":2}\n{\n1e999\n"),
            (
                "merge.txt",
                "<<<<<<< HEAD\nnew  \r\n=======\nold\n>>>>>>> topic",
            ),
            (
                "app.py",
                "def f(k=[]):\n    try:\n        if (k,): pass\n    except: pass\n",
            ),
            (
                "guide.md",
                concat!(
                    "# A\n\n### B\n\n### B\n\n##\n\n# C\n\n",
                    "![](photo.png) [](x.md) [click here](y.md)\n\n",
                    "[visit][undef]\n\n[old]: other.md\n[old]: newer.md\n\n",
                    "~~~json\n{bad}\n~~~\n\n~~~\n",
                ),
            ),
        ];
        for (name, example) in examples {
            fs::write(root.join(name), example).unwrap();
        }
        let output = quality(root, &["--format", "summary"], 1);
        let report: Value = serde_json::from_str(&output).unwrap();
        let codes = report["rules"].as_object().unwrap();
        let listed = quality(root, &["--list-rules"], 0);
        assert_eq!(codes.len(), listed.lines().count());
        for line in listed.lines() {
            let id = line.split_whitespace().next().unwrap();
            assert_eq!(codes[id], 1, "{id}");
        }
        assert_eq!(report["errors"], 4);
    }

    #[test]
    fn fenced_json_limits_follow_json_warning_filters_and_thresholds() {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        let large = "x".repeat(64 * 1024);
        let guide = format!("~~~json\n[1e999,]\n~~~\n\n~~~JSON\n\"{large}\"\n~~~\n");
        fs::write(root.join("guide.md"), guide).unwrap();
        let text = quality(root, &[], 0);
        assert!(text.contains("warning JSON003 guide.md:1"));
        assert!(text.contains("warning JSON003 guide.md:5"));
        assert!(text.contains("64 KiB"));
        for rule in ["JSON", "JSON003", "FNC,JSON003"] {
            let strict = quality(root, &["--only", rule, "--fail-on", "warning"], 1);
            assert_eq!(strict, text);
        }
        quality(root, &["--only", "FNC", "--fail-on", "warning"], 0);
    }

    #[test]
    fn jsonl_warnings_cannot_hide_a_late_error_from_the_hook_or_filters() {
        let dir = TempDir::new().unwrap();
        let input = "{\"x\":1,\"x\":2}\n".repeat(21) + "{\n";
        fs::write(dir.path().join("events.jsonl"), input).unwrap();
        for args in [&[][..], &["--only", "JSON001"][..]] {
            let text = quality(dir.path(), args, 1);
            assert!(text.contains("error JSON001 events.jsonl:22"));
        }
    }

    #[test]
    fn summary_exposes_only_counts_and_rule_ids() {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        fs::write(root.join("sample.jsonl"), "{\n[\n").unwrap();
        fs::write(root.join("sample.md"), GAP).unwrap();
        let output = quality(root, &["--format", "summary", "--fail-on", "never"], 0);
        assert_eq!(
            serde_json::from_str::<Value>(&output).unwrap(),
            serde_json::json!({
                "files": 2, "skipped": 0, "errors": 2, "warnings": 1,
                "rules": {"JSON001": 2, "HDG001": 1}
            })
        );
    }

    #[test]
    fn never_still_emits_sarif_locations_for_errors() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("bad.json"), INVALID).unwrap();
        let stdout = quality(dir.path(), &["--format", "sarif", "--fail-on", "never"], 0);
        let report: Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(report["version"], "2.1.0");
        let results = report["runs"][0]["results"].as_array().unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0]["level"], "error");
        assert!(results[0]["ruleId"].as_str().unwrap().starts_with("JSON"));
        let location = &results[0]["locations"][0]["physicalLocation"];
        assert_eq!(location["artifactLocation"]["uri"], "bad.json");
        assert_eq!(location["region"]["startLine"], 2);
    }

    #[test]
    fn invalid_arguments_and_missing_roots_are_operational_failures() {
        let dir = TempDir::new().unwrap();
        quality(dir.path(), &["--format", "bogus"], 2);
        quality(dir.path(), &["--fail-on", "bogus"], 2);
        quality(dir.path(), &["--only", "unknown"], 2);
        quality(dir.path(), &["--staged", "."], 2);
        quality(dir.path(), &["missing", "--fail-on", "never"], 2);
    }

    #[test]
    fn staged_reads_only_index_content_even_when_both_files_change_again() {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        let git = |args: &[&str]| {
            let output = isolated(root, "git")
                .args([
                    "-c",
                    "core.hooksPath=.git/no-hooks",
                    "-c",
                    "core.fsmonitor=false",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "{args:?}: {output:?}");
            output.stdout
        };
        git(&["init", "--quiet", "--template="]);
        fs::write(root.join("index.json"), INVALID).unwrap();
        fs::write(root.join("disk.json"), "{}\n").unwrap();
        git(&["add", "--", "index.json", "disk.json"]);
        fs::write(root.join("index.json"), "{}\n").unwrap();
        fs::write(root.join("disk.json"), INVALID).unwrap();
        fs::write(root.join("untracked.json"), INVALID).unwrap();

        let stdout = quality(root, &["--staged", "--only", "JSON", "--format", "json"], 1);
        let report: Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(report["files"], 2);
        assert_eq!(report["issues"].as_array().unwrap().len(), 1);
        assert_eq!(report["issues"][0]["path"], "index.json");
        assert_eq!(git(&["show", ":index.json"]), INVALID.as_bytes());
        assert_eq!(fs::read_to_string(root.join("disk.json")).unwrap(), INVALID);
    }
}
