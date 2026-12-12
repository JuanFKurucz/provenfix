//! Offline code and documentation checks. Never execute or rewrite input files.

use crate::Error;
use clap::{Args, ValueEnum};
use std::path::{Path, PathBuf};

mod accessibility;
mod conflicts;
mod fences;
mod focus;
mod headings;
mod json;
mod python;
mod references;
mod render;
mod rust;
mod whitespace;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum Format {
    Text,
    Json,
    Sarif,
    /// JSON counts by rule, without paths, lines or messages.
    Summary,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum Threshold {
    Error,
    Warning,
    Never,
}

/// Arguments to the offline quality command.
#[derive(Args)]
pub struct Quality {
    /// Directory to scan (default: current directory).
    root: Option<PathBuf>,
    /// Read staged files directly from the Git index.
    #[arg(long, conflicts_with = "root")]
    staged: bool,
    /// Report format. SARIF can be imported into code scanning tools.
    #[arg(long, value_enum, default_value = "text")]
    format: Format,
    /// Lowest severity that returns exit code 1.
    #[arg(long, value_enum, default_value = "error")]
    fail_on: Threshold,
    /// Include only these rule families or IDs. Repeat or separate with commas.
    #[arg(long, value_delimiter = ',', value_name = "RULE")]
    only: Vec<String>,
    /// Print available rule IDs and exit without scanning files.
    #[arg(long)]
    list_rules: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Severity {
    Error,
    Warning,
}

struct File {
    path: PathBuf,
    text: String,
}

impl File {
    fn extension(&self) -> &str {
        self.path.extension().and_then(|e| e.to_str()).unwrap_or("")
    }

    fn is_markdown(&self) -> bool {
        matches!(
            self.extension().to_ascii_lowercase().as_str(),
            "md" | "markdown" | "mdx"
        )
    }
}

#[derive(Debug)]
struct Issue {
    path: PathBuf,
    line: usize,
    code: &'static str,
    message: String,
    severity: Severity,
}

impl Issue {
    fn warning(file: &File, line: usize, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            path: file.path.clone(),
            line,
            code,
            message: message.into(),
            severity: Severity::Warning,
        }
    }

    fn error(file: &File, line: usize, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Error,
            ..Self::warning(file, line, code, message)
        }
    }
}

#[derive(Default)]
struct Report {
    files: usize,
    skipped: usize,
    issues: Vec<Issue>,
}

// Keep the public rule names in one place for CLI validation and discovery.
const RULES: &[(&str, &str)] = &[
    ("A11Y001", "Image with no alternative text"),
    ("A11Y002", "Link with no accessible name"),
    ("A11Y003", "Generic link text"),
    ("FNC001", "Unclosed fenced block"),
    ("FNC002", "Missing fence language"),
    ("FNC003", "Malformed JSON example"),
    ("HDG001", "Skipped heading level"),
    ("HDG002", "Empty heading"),
    ("HDG003", "Additional level-one heading"),
    ("HDG004", "Duplicate sibling heading"),
    ("JSON001", "Invalid JSON or JSON Lines record"),
    ("JSON002", "Duplicate object key"),
    ("JSON003", "JSON exceeds parser limits"),
    ("MRG001", "Unresolved merge conflict"),
    ("PY001", "Mutable Python default argument"),
    ("PY002", "Bare except clause"),
    ("PY003", "Tuple used as a condition"),
    ("REF001", "Duplicate link definition"),
    ("REF002", "Undefined link reference"),
    ("REF003", "Unused link definition"),
    ("RST001", "Rust dbg! macro"),
    ("RST002", "Rust todo! macro"),
    ("RST003", "Rust unimplemented! macro"),
    ("TST001", "Focused JavaScript or TypeScript test"),
    ("WSP001", "Mixed line endings"),
    ("WSP002", "Missing final newline"),
    ("WSP003", "Trailing whitespace"),
];

fn excluded(name: &str) -> bool {
    matches!(
        name,
        ".git"
            | ".hg"
            | ".svn"
            | ".worktrees"
            | "vendor"
            | "node_modules"
            | "target"
            | "dist"
            | "coverage"
            | ".venv"
            | "venv"
            | "__pycache__"
            | ".next"
    )
}

pub(crate) fn supported(path: &Path) -> bool {
    if path.iter().any(|s| s.to_str().is_some_and(excluded)) {
        return false;
    }
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
    if matches!(
        name,
        "package-lock.json" | "pnpm-lock.yaml" | "yarn.lock" | "Cargo.lock"
    ) || name.ends_with(".min.js")
        || name.ends_with(".min.css")
    {
        return false;
    }
    matches!(name, "Dockerfile" | "Makefile")
        || matches!(
            path.extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase()
                .as_str(),
            "md" | "mdx"
                | "markdown"
                | "rst"
                | "txt"
                | "json"
                | "jsonl"
                | "toml"
                | "yaml"
                | "yml"
                | "rs"
                | "js"
                | "ts"
                | "tsx"
                | "jsx"
                | "mjs"
                | "cjs"
                | "py"
                | "pyi"
                | "html"
                | "css"
                | "c"
                | "h"
                | "hpp"
                | "cpp"
                | "cs"
                | "java"
                | "kt"
                | "swift"
                | "go"
                | "rb"
                | "php"
                | "sql"
                | "sh"
                | "bash"
                | "ps1"
                | "vue"
                | "svelte"
        )
}

fn included(code: &str, filter: &str) -> bool {
    filter == code || filter == &code[..code.len() - 3]
}

impl Report {
    fn visit(&mut self, path: PathBuf, input: Result<String, String>, filters: &[String]) {
        let Ok(text) = input else {
            self.skipped += 1;
            return;
        };
        if text.contains('\0') {
            self.skipped += 1;
            return;
        }
        self.files += 1;
        let file = File {
            path,
            text: text
                .strip_prefix('\u{feff}')
                .map(str::to_owned)
                .unwrap_or(text),
        };
        let mut run = |family: &str, check: fn(&File, &mut Vec<Issue>)| {
            if filters.is_empty() || filters.iter().any(|rule| rule.starts_with(family)) {
                check(&file, &mut self.issues);
            }
        };
        run("MRG", conflicts::check);
        run("WSP", whitespace::check);
        if file.is_markdown() {
            run("HDG", headings::check);
            run("FNC", fences::check);
            run("A11Y", accessibility::check);
            run("REF", references::check);
        }
        match file.extension().to_ascii_lowercase().as_str() {
            "json" | "jsonl" => run("JSON", json::check),
            "rs" => run("RST", rust::check),
            "js" | "ts" | "jsx" | "tsx" | "cjs" | "mjs" => run("TST", focus::check),
            "py" | "pyi" => run("PY", python::check),
            _ => (),
        }
    }
}

impl Quality {
    /// Render a deterministic report and indicate whether the chosen threshold was reached.
    pub fn run(&self) -> Result<(String, bool), Error> {
        if self.list_rules {
            return Ok((
                RULES
                    .iter()
                    .map(|(id, name)| format!("{id:<10} {name}\n"))
                    .collect(),
                false,
            ));
        }
        let filters: Vec<_> = self
            .only
            .iter()
            .map(|s| s.trim().to_ascii_uppercase())
            .collect();
        if filters
            .iter()
            .any(|f| !RULES.iter().any(|(code, _)| included(code, f)))
        {
            return Err("unknown quality rule; use quality --list-rules".into());
        }
        let mut report = Report::default();
        if self.staged {
            crate::check::staged_texts(|path, data| report.visit(path, data, &filters))?;
        } else {
            let root = self
                .root
                .as_deref()
                .unwrap_or(Path::new("."))
                .canonicalize()?;
            if !root.is_dir() {
                return Err("the root must be a directory".into());
            }
            // Keep directory-sensitive rules consistent for e.g. "quality tests"
            // and "quality .", while reporting paths relative to the scan root.
            let context = root
                .ancestors()
                .find(|dir| dir.join(".git").exists())
                .or_else(|| root.parent())
                .unwrap_or(&root);
            let walk = ignore::WalkBuilder::new(&root)
                .hidden(false)
                .follow_links(false)
                .git_global(false)
                .git_exclude(false)
                .filter_entry(|e| {
                    e.depth() == 0
                        || (!e.file_name().to_str().is_some_and(excluded)
                            && (!e.file_type().is_some_and(|t| t.is_dir())
                                || !e.path().join(".git").exists()))
                })
                .build();
            for entry in walk {
                let entry = entry?;
                if !entry.file_type().is_some_and(|t| t.is_file()) {
                    continue;
                }
                let path = entry.path().strip_prefix(&root)?;
                if supported(path) {
                    let input = std::fs::File::open(entry.path())
                        .map_err(|e| e.to_string())
                        .and_then(crate::check::read);
                    let relative = entry.path().strip_prefix(context)?;
                    let before = report.issues.len();
                    report.visit(relative.to_owned(), input, &filters);
                    if relative != path {
                        for issue in &mut report.issues[before..] {
                            issue.path = path.to_owned();
                        }
                    }
                }
            }
        }
        if !filters.is_empty() {
            report
                .issues
                .retain(|i| filters.iter().any(|f| included(i.code, f)));
        }
        report
            .issues
            .sort_by(|a, b| (&a.path, a.line, a.code).cmp(&(&b.path, b.line, b.code)));
        let failed = match self.fail_on {
            Threshold::Never => false,
            Threshold::Error => report.issues.iter().any(|i| i.severity == Severity::Error),
            Threshold::Warning => !report.issues.is_empty(),
        };
        Ok((render::render(&report, self.format), failed))
    }
}
