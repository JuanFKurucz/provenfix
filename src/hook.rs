//! Install only on explicit request. Never overwrite or redirect another hook.

use provenfix::Error;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::process::{Command, ExitCode};

fn git() -> Command {
    let mut cmd = Command::new("git");
    cmd.args(["-c", "safe.bareRepository=explicit"]);
    cmd
}

pub(super) fn install(incoming: bool, quality: bool) -> Result<ExitCode, Error> {
    let inside = git()
        .args(["rev-parse", "--is-inside-work-tree"])
        .output()?;
    if !inside.status.success() || !inside.stdout.starts_with(b"true") {
        return Err("run install-hook inside a Git working tree".into());
    }
    let custom = git()
        .args(["config", "--get", "core.hooksPath"])
        .output()?;
    match custom.status.code() {
        Some(1) => {}
        Some(0) => {
            return Err("core.hooksPath is configured. Add 'provenfix check --staged' to your existing pre-commit hook.".into());
        }
        _ => return Err("could not check Git hook configuration".into()),
    }
    let result = git()
        .args(["rev-parse", "--git-path", "hooks/pre-commit"])
        .output()?;
    if !result.status.success() {
        return Err("cannot locate the Git hooks directory".into());
    }
    let name = String::from_utf8(result.stdout)?;
    let path = Path::new(name.trim_end_matches(['\r', '\n']));
    let parent = path.parent().ok_or("invalid Git hook path")?;
    // Git clients can have a different PATH from the shell doing the install.
    let executable = std::env::current_exe()?;
    let executable = executable.to_str().ok_or("non-UTF-8 executable path")?;
    #[cfg(windows)]
    let executable = executable.trim_start_matches(r"\\?\").replace('\\', "/");
    let quoted = executable.replace('\'', "'\\''");
    fs::create_dir_all(parent)?;
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o755);
    }
    let mut hook = match options.open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(
                "pre-commit already exists. Add 'provenfix check --staged' to it manually.".into(),
            );
        }
        Err(e) => return Err(e.into()),
    };
    let extra = if incoming { " --incoming" } else { "" };
    let check = format!("'{quoted}' check --staged{extra}");
    if quality {
        writeln!(
            hook,
            "#!/bin/sh\n{check} || exit $?\nexec '{quoted}' quality --staged"
        )?;
    } else {
        writeln!(hook, "#!/bin/sh\nexec {check}")?;
    }
    println!("Installed Provenfix in the repository's pre-commit hook.");
    Ok(ExitCode::SUCCESS)
}
