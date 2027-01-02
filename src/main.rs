//! Command line front end of provenfix.

#![forbid(unsafe_code)]

use clap::{Args, Parser, Subcommand, ValueEnum};
use provenfix::{Error, Options, fix};
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

mod hook;

/// Code and documentation quality tool.
///
/// Its first feature finds broken documentation links, shows the fixes that it
/// has evidence for, and applies them only when asked.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Report broken and fixable links. Exits 1 if there are any.
    Check {
        #[command(flatten)]
        scope: Scope,
        /// Check local links in staged documents against the Git index, offline.
        /// Takes no directory.
        #[arg(long, conflicts_with = "root")]
        staged: bool,
        /// Also check newly broken links from unchanged Markdown to staged targets.
        #[arg(long, requires = "staged")]
        incoming: bool,
        /// Explain staged coverage on stderr, even when there is no report.
        #[arg(long, requires = "staged")]
        explain: bool,
        /// Exit 3 for skipped documents or unverified or blocked links.
        /// Broken or fixable links still take precedence (exit 1).
        #[arg(long)]
        strict: bool,
        /// Report format.
        #[arg(long, value_enum, default_value = "text")]
        format: Format,
    },
    /// Run offline quality checks on source files and documentation.
    Quality(provenfix::quality::Quality),
    /// Install a read-only Git pre-commit hook in this repository.
    InstallHook {
        /// Also detect incoming links broken by staged changes.
        #[arg(long)]
        incoming: bool,
        /// Also reject staged files with high-confidence quality errors.
        #[arg(long)]
        quality: bool,
    },
    /// Show the suggested repairs: links whose replacement passes the checks. Only
    /// `--write` changes files.
    Fix {
        #[command(flatten)]
        scope: Scope,
        /// Change the files. Without it, a unified diff is printed.
        #[arg(long, conflicts_with = "dry_run")]
        write: bool,
        /// Print a unified diff and write nothing, which is the default.
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Format {
    Text,
    Json,
}

#[derive(Args)]
struct Scope {
    /// Directory to scan (default: current directory).
    root: Option<PathBuf>,
    /// Leave links starting with this prefix alone. Repeatable.
    #[arg(long, value_name = "PREFIX", value_parser = clap::builder::NonEmptyStringValueParser::new())]
    allow: Vec<String>,
    /// Start no new request after this many minutes. The report is still
    /// printed, with the rest as UNVERIFIED.
    #[arg(long, value_name = "MINUTES", default_value_t = 15, value_parser = clap::value_parser!(u32).range(1..=1440))]
    time_limit: u32,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match execute(cli.command) {
        Ok(code) => code,
        Err(error) => {
            // If stderr is gone too there is nobody left to tell.
            let _ = writeln!(std::io::stderr(), "provenfix: {error}");
            ExitCode::from(2)
        }
    }
}

impl Scope {
    fn root(&self) -> &std::path::Path {
        self.root
            .as_deref()
            .unwrap_or_else(|| std::path::Path::new("."))
    }

    fn scan(&self) -> Result<provenfix::Report, Error> {
        let options = Options {
            allow: self.allow.clone(),
            time_limit: Duration::from_secs(60 * u64::from(self.time_limit)),
            github_token: std::env::var("GITHUB_TOKEN").ok().filter(|t| !t.is_empty()),
            ..Options::default()
        };
        let runtime = tokio::runtime::Runtime::new()?;
        runtime.block_on(provenfix::run(self.root(), options))
    }
}

fn execute(command: Command) -> Result<ExitCode, Error> {
    let mut out = std::io::stdout().lock();
    match command {
        Command::InstallHook { incoming, quality } => hook::install(incoming, quality),
        Command::Quality(options) => {
            let (text, failed) = options.run()?;
            out.write_all(text.as_bytes())?;
            Ok(ExitCode::from(u8::from(failed)))
        }
        Command::Check {
            strict,
            scope,
            staged,
            incoming,
            explain,
            format,
        } => {
            let json = format == Format::Json;
            let report = if incoming {
                provenfix::check_staged_incoming(&scope.allow)?
            } else if staged {
                provenfix::check_staged(&scope.allow)?
            } else {
                scope.scan()?
            };
            if staged {
                if explain {
                    // A diagnostic failure must not hide a failing check or block a hook.
                    let explanation = provenfix::explain_staged(&report, incoming)
                        .unwrap_or_else(|_| "Staged coverage unavailable.\n".to_owned());
                    let _ = std::io::stderr().write_all(explanation.as_bytes());
                }
                // A program that asked for JSON always gets a document.
                if !json {
                    if report.files == 0 && report.skipped.is_empty() {
                        return Ok(ExitCode::SUCCESS);
                    }
                    if incoming {
                        writeln!(
                            out,
                            "Staged documents and incoming links. External URLs are not checked."
                        )?;
                    } else {
                        writeln!(out, "Staged documents only. External URLs are not checked.")?;
                    }
                }
            }
            let text = if json {
                report.to_json()
            } else {
                report.render()
            };
            out.write_all(text.as_bytes())?;
            let mut code = u8::from(report.has_problems());
            if (strict || report.no_documents)
                && let Some(why) = report.incomplete()
            {
                let label = if strict {
                    "INCOMPLETE (--strict)"
                } else {
                    "WARNING"
                };
                // Standard output holds the JSON document and nothing else.
                if json {
                    writeln!(std::io::stderr(), "{label}: {why}")?;
                } else {
                    writeln!(out, "{label}: {why}")?;
                }
                if strict && code == 0 {
                    code = 3;
                }
            }
            Ok(ExitCode::from(code))
        }
        Command::Fix {
            scope,
            write,
            dry_run,
        } => {
            let report = scope.scan()?;
            let changes = fix::changes(&report);
            if write {
                let done = fix::write(scope.root(), &changes);
                out.write_all(report.render().as_bytes())?;
                done?;
            } else {
                // The diff alone on stdout, so it can be piped to `git apply`.
                std::io::stderr().write_all(report.render().as_bytes())?;
                let mut diff = fix::diff(&changes);
                // `git apply` needs the bytes as they are, and a person does not.
                if std::io::stdout().is_terminal() {
                    diff = provenfix::readable(&diff);
                }
                out.write_all(diff.as_bytes())?;
                if !dry_run && !changes.is_empty() {
                    let hint = "Nothing was written. To change the files, add --write.";
                    writeln!(std::io::stderr(), "{hint}")?;
                }
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}
