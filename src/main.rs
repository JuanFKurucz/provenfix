//! Command line front end of provenfix.

#![forbid(unsafe_code)]

use clap::{Args, Parser, Subcommand};
use provenfix::{Error, Options, fix};
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;

/// Code and documentation quality tool.
///
/// Its first feature finds broken documentation links and applies only the
/// fixes it can prove.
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
        /// Exit 3 for skipped documents or unverified or blocked links.
        /// Broken or fixable links still take precedence (exit 1).
        #[arg(long)]
        strict: bool,
    },
    /// Rewrite links for which the replacement is proven.
    Fix {
        #[command(flatten)]
        scope: Scope,
        /// Print a unified diff instead of writing.
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Args)]
struct Scope {
    /// Directory to scan. Nothing outside it is checked or changed.
    #[arg(default_value = ".")]
    root: PathBuf,
    /// Leave links starting with this prefix alone. Repeatable.
    #[arg(long, value_name = "PREFIX", value_parser = clap::builder::NonEmptyStringValueParser::new())]
    allow: Vec<String>,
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

fn execute(command: Command) -> Result<ExitCode, Error> {
    let (scope, dry_run) = match &command {
        Command::Check { scope, .. } => (scope, true),
        Command::Fix { scope, dry_run } => (scope, *dry_run),
    };
    let options = Options {
        allow: scope.allow.clone(),
        github_token: std::env::var("GITHUB_TOKEN").ok().filter(|t| !t.is_empty()),
        ..Options::default()
    };
    let runtime = tokio::runtime::Runtime::new()?;
    let report = runtime.block_on(provenfix::run(&scope.root, options))?;
    let mut out = std::io::stdout().lock();
    match command {
        Command::Check { strict, .. } => {
            out.write_all(report.render().as_bytes())?;
            let mut code = u8::from(report.has_problems());
            if strict && let Some(why) = report.incomplete() {
                writeln!(out, "INCOMPLETE (--strict): {why}")?;
                if code == 0 {
                    code = 3;
                }
            }
            Ok(ExitCode::from(code))
        }
        Command::Fix { .. } => {
            let changes = fix::changes(&report);
            if dry_run {
                // The diff alone on stdout, so it can be piped to `git apply`.
                std::io::stderr().write_all(report.render().as_bytes())?;
                out.write_all(fix::diff(&changes).as_bytes())?;
            } else {
                fix::write(&scope.root, &changes)?;
                out.write_all(report.render().as_bytes())?;
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}
