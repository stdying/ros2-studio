//! Process and path helpers.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::error::Error;

/// Workspace root (`XTASK_ROOT` overrides it, so a separately built xtask can act on a copy).
pub(crate) fn root() -> PathBuf {
    if let Some(r) = env::var_os("XTASK_ROOT") {
        return PathBuf::from(r);
    }
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest.parent().map_or_else(|| manifest.to_path_buf(), Path::to_path_buf)
}

/// `cargo` of the running toolchain, executed in the workspace root.
pub(crate) fn cargo() -> Command {
    let mut c = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    c.current_dir(root());
    c
}

fn shown(cmd: &Command) -> String {
    let args: Vec<_> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
    format!("{} {}", cmd.get_program().to_string_lossy(), args.join(" "))
}

/// Prints and runs a command with inherited stdio.
pub(crate) fn sh(cmd: &mut Command) -> Result<(), Error> {
    let command = shown(cmd);
    println!("$ {command}");
    let status = cmd.status().map_err(|source| Error::Spawn { command: command.clone(), source })?;
    if status.success() {
        Ok(())
    } else {
        Err(Error::Failed { command, status })
    }
}

/// Runs a command and returns its stdout (stderr is inherited).
pub(crate) fn capture(cmd: &mut Command) -> Result<String, Error> {
    let command = shown(cmd);
    let out = cmd.stderr(std::process::Stdio::inherit()).output().map_err(|source| Error::Spawn { command: command.clone(), source })?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(Error::Failed { command, status: out.status })
    }
}

/// Stdout of a probe command (trimmed); `None` when it cannot run or fails.
pub(crate) fn probe(program: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).current_dir(root()).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Looks up an executable in `PATH`.
pub(crate) fn which(name: &str) -> Option<PathBuf> {
    let exts: Vec<String> = if cfg!(windows) {
        env::var("PATHEXT").unwrap_or_else(|_| ".EXE;.BAT;.CMD".into()).split(';').map(str::to_lowercase).collect()
    } else {
        vec![String::new()]
    };
    env::split_paths(&env::var_os("PATH")?).find_map(|dir| exts.iter().map(|e| dir.join(format!("{name}{e}"))).find(|p| p.is_file()))
}

pub(crate) fn exe(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

/// Stable 64-bit FNV-1a hash as 16 hex digits (cache keys; `DefaultHasher` is not stable
/// across Rust releases).
pub(crate) fn fnv1a64(data: &[u8]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in data {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// `fs` result with the path in the error.
pub(crate) fn io<T>(path: &Path, r: std::io::Result<T>) -> Result<T, Error> {
    r.map_err(|source| Error::Io { path: path.display().to_string(), source })
}

/// Replaces `dst` with a copy of the files directly in `src` (with `recursive`, of its whole
/// tree) for which `keep` returns true.
pub(crate) fn copy_files(src: &Path, dst: &Path, recursive: bool, keep: &dyn Fn(&Path) -> bool) -> Result<(), Error> {
    if dst.exists() {
        io(dst, std::fs::remove_dir_all(dst))?;
    }
    io(dst, std::fs::create_dir_all(dst))?;
    for entry in io(src, std::fs::read_dir(src))? {
        let path = io(src, entry)?.path();
        let target = dst.join(path.file_name().unwrap_or_default());
        if path.is_dir() {
            if recursive {
                copy_files(&path, &target, true, keep)?;
            }
        } else if keep(&path) {
            io(&path, std::fs::copy(&path, &target))?;
        }
    }
    Ok(())
}

/// First `major.minor.patch` triple in `text` (e.g. from `rustc --version`).
pub(crate) fn version_triple(text: &str) -> Option<(u32, u32, u32)> {
    text.split(|c: char| !(c.is_ascii_digit() || c == '.')).find_map(|word| {
        let mut it = word.split('.').map(|s| s.parse::<u32>().ok());
        match (it.next(), it.next(), it.next()) {
            (Some(Some(a)), Some(Some(b)), Some(Some(c))) => Some((a, b, c)),
            _ => None,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_version_triples() {
        assert_eq!(version_triple("rustc 1.99.1 (58cf8f9c3 2026-10-13)"), Some((1, 99, 1)));
        assert_eq!(version_triple("cargo 1.87.0-nightly"), Some((1, 87, 0)));
        assert_eq!(version_triple("6.12.0"), Some((6, 12, 0)));
        assert_eq!(version_triple("no version here 1.2"), None);
    }

    #[test]
    fn fnv1a64_matches_reference_values() {
        assert_eq!(fnv1a64(b""), "cbf29ce484222325");
        assert_eq!(fnv1a64(b"a"), "af63dc4c8601ec8c");
        assert_eq!(fnv1a64(b"foobar"), "85944171f73967e8");
    }
}
