#![forbid(unsafe_code)]

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::process::{Command, Stdio};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerMode {
    Subprocess,
    InProcess,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerExecutable {
    pub program: PathBuf,
    pub prefix_args: Vec<OsString>,
}

pub(super) fn resolve_worker_executable(
    explicit: Option<WorkerExecutable>,
) -> Result<WorkerExecutable, String> {
    resolve_with(
        explicit,
        std::env::var_os("RV_WORKER_PATH"),
        std::env::current_exe,
    )
}

fn resolve_with(
    explicit: Option<WorkerExecutable>,
    env_path: Option<OsString>,
    current_exe: impl FnOnce() -> std::io::Result<PathBuf>,
) -> Result<WorkerExecutable, String> {
    let executable = if let Some(executable) = explicit {
        executable
    } else if let Some(path) = env_path {
        WorkerExecutable {
            program: path.into(),
            prefix_args: Vec::new(),
        }
    } else {
        let program =
            current_exe().map_err(|error| format!("Cannot resolve worker executable: {error}"))?;
        let stem = program.file_stem().and_then(OsStr::to_str);
        if !stem.is_some_and(|name| name.eq_ignore_ascii_case("reelvox")) {
            return Err("Worker executable is unresolved. Provide an explicit executable or RV_WORKER_PATH.".into());
        }
        WorkerExecutable {
            program,
            prefix_args: Vec::new(),
        }
    };
    if executable.program.as_os_str().is_empty() {
        return Err("Worker executable path is empty".into());
    }
    Ok(executable)
}

pub(super) fn worker_command(executable: &WorkerExecutable, mode: &str) -> Command {
    let mut command = Command::new(&executable.program);
    command
        .args(&executable.prefix_args)
        .args(["--worker", mode])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolution_uses_only_the_configured_sources() {
        let explicit = WorkerExecutable {
            program: "worker".into(),
            prefix_args: vec!["prefix".into()],
        };
        let current = || Ok(PathBuf::from("/bin/reelvox.exe"));
        assert_eq!(
            resolve_with(Some(explicit.clone()), Some("env".into()), current).unwrap(),
            explicit
        );
        assert_eq!(
            resolve_with(None, Some("env".into()), current)
                .unwrap()
                .program,
            PathBuf::from("env")
        );
        assert_eq!(
            resolve_with(None, None, current).unwrap().program,
            PathBuf::from("/bin/reelvox.exe")
        );
        assert!(resolve_with(None, Some("".into()), current).is_err());
        assert!(resolve_with(None, None, || Ok("reelvox-worker".into())).is_err());
    }
}
