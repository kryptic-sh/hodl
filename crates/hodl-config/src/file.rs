//! Reading and writing a TOML file of the user's: config, address book, known
//! hosts.

use std::fs::{
    File,
    OpenOptions,
};
use std::io::{
    ErrorKind,
    Write,
};
use std::path::Path;
use std::sync::atomic::{
    AtomicU64,
    Ordering,
};

use serde::de::DeserializeOwned;

use crate::error::ConfigError;

/// Parse the file at `path`, or give `T::default()` if there is none.
///
/// Every other failure is an error: a file that is there and does not load must
/// never pass for an absent one, or a save overwrites it.
pub(crate) fn load_toml<T: DeserializeOwned + Default>(path: &Path) -> Result<T, ConfigError> {
    let src = match std::fs::read_to_string(path) {
        Ok(src) => src,
        // A symlink to nothing, the file or a directory above it, is something
        // the user set up: an unmounted disk, say.
        Err(e)
            if e.kind() == ErrorKind::NotFound
                && !path.ancestors().any(|p| p.is_symlink() && !p.exists()) =>
        {
            return Ok(T::default());
        }
        Err(source) => {
            return Err(ConfigError::Io {
                path: path.to_path_buf(),
                source,
            });
        }
    };
    toml::from_str(&src).map_err(|e| parse_error(path, &src, &e))
}

/// Replace the file at `path` with `content`, so that a crash or a full disk
/// leaves the old file or the new one.
///
/// A symlink stays one, an existing file keeps its permissions, and a new one
/// is the user's alone (on Unix).
pub fn write_atomic(path: &Path, content: &str) -> std::io::Result<()> {
    static WRITES: AtomicU64 = AtomicU64::new(0);

    let path = if path.is_symlink() {
        std::fs::canonicalize(path)?
    } else {
        path.to_path_buf()
    };
    let tmp = path.with_extension(format!(
        "toml.{}.{}.tmp",
        std::process::id(),
        WRITES.fetch_add(1, Ordering::Relaxed)
    ));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(&tmp)?;
    let written = fill(file, &path, content).and_then(|()| std::fs::rename(&tmp, &path));
    if written.is_err() {
        // The write's error is the one to report, not the cleanup's.
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// Write `content` to the temporary `file` that is to replace `path`.
fn fill(mut file: File, path: &Path, content: &str) -> std::io::Result<()> {
    match std::fs::metadata(path) {
        Ok(old) => file.set_permissions(old.permissions())?,
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    file.write_all(content.as_bytes())?;
    file.sync_all()
}

fn parse_error(path: &Path, src: &str, e: &toml::de::Error) -> ConfigError {
    let offset = e.span().map_or(0, |span| span.start).min(src.len());
    let before = &src.as_bytes()[..offset];
    let line_start = before
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |p| p + 1);
    ConfigError::Parse {
        path: path.to_path_buf(),
        line: before.iter().filter(|&&b| b == b'\n').count() + 1,
        col: String::from_utf8_lossy(&before[line_start..])
            .chars()
            .count()
            + 1,
        message: without_value(e.message()),
    }
}

/// serde quotes a wrong string value, and a string in these files can be an
/// address or an RPC URL with an API key in it, so it is left out.
fn without_value(message: &str) -> String {
    for (opening, closing, kept) in [
        ("string \"", "\", expected", "string"),
        ("unknown variant `", "`, expected", "unknown variant"),
    ] {
        if let Some((head, tail)) = message.split_once(opening) {
            return match tail.rsplit_once(closing) {
                Some((_, expected)) => format!("{head}{kept}, expected{expected}"),
                None => format!("{head}{kept}"),
            };
        }
    }
    message.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_new_file_is_the_users_alone() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("new.toml");
        write_atomic(&path, "x").unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn a_failed_write_leaves_no_temporary_file() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("taken.toml");
        std::fs::create_dir(&path).unwrap();
        assert!(write_atomic(&path, "x").is_err());
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 1);
    }
}
