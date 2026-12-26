//! Files and directories that are the user's alone: what hodl keeps in its data
//! directory.
//!
//! On Unix they are made with mode 0600, directories 0700, and [`restrict`]
//! takes the group's and others' access from what is there already. Windows has
//! no modes: a file there takes the access list of its directory, and the
//! default data directory is under the user's profile, which lets in the user,
//! the system and administrators. A `--data-dir` elsewhere gets what its parent
//! grants, and hodl does not change that.

use std::fs::{
    self,
    File,
    OpenOptions,
    TryLockError,
};
use std::io::{
    self,
    ErrorKind,
    Read,
    Write,
};
use std::path::{
    Path,
    PathBuf,
};
use std::sync::atomic::{
    AtomicU64,
    Ordering,
};

/// Create `dir` and whatever is missing above it. What is there keeps its mode.
pub fn create_dir_all(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

/// `options`, with a file they create the user's alone.
pub fn options(options: &mut OpenOptions) -> &mut OpenOptions {
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(options, 0o600);
    options
}

/// Put `content` in the file at `path`, in place of any that is there, so that a
/// crash leaves the old file or the new one.
pub fn replace(path: &Path, content: &[u8]) -> io::Result<()> {
    let (tmp, held) = write_beside(path, content)?;
    let renamed = fs::rename(&tmp, path).inspect_err(|_| {
        // The rename's error is the one to report, not the cleanup's.
        let _ = fs::remove_file(&tmp);
    });
    // Unlocked by hand: Windows releases the lock of a closed file in its own
    // time, and nothing can read the file until then.
    let _ = held.unlock();
    renamed
}

/// Like [`replace`], for a file that must not be there yet: one that is, made a
/// moment ago included, stays, and the error is [`ErrorKind::AlreadyExists`].
pub fn create(path: &Path, content: &[u8]) -> io::Result<()> {
    let (tmp, held) = write_beside(path, content)?;
    let named = rename_unlinked(&tmp, path, fs::hard_link(&tmp, path));
    // Gone already if it was renamed.
    let _ = fs::remove_file(&tmp);
    // As in `replace`, now that the temporary name is gone.
    let _ = held.unlock();
    named?;
    // So that a power cut cannot take back the name, or that of a directory
    // just made for it. The file is in place by now, so a failure here is not
    // reported as one of the write. Windows has no such call.
    #[cfg(unix)]
    for dir in path.ancestors().skip(1).take(2) {
        let _ = File::open(dir).and_then(|dir| dir.sync_all());
    }
    Ok(())
}

/// What is left to do once giving the file at `tmp` the name `path` by a hard
/// link came to `linked`. A link is refused where there is a file already,
/// which a rename would replace. Where there are no links (FAT, some network
/// file systems), the look and the rename are two steps.
fn rename_unlinked(tmp: &Path, path: &Path, linked: io::Result<()>) -> io::Result<()> {
    linked.or_else(|e| match e.kind() {
        ErrorKind::AlreadyExists => Err(e),
        _ if path.exists() => Err(ErrorKind::AlreadyExists.into()),
        _ => fs::rename(tmp, path),
    })
}

/// The temporary names tried for one write before it is given up.
const TEMPORARY_NAME_TRIES: u32 = 100;

/// Write `content` to a new file beside `path`, on the disk when this returns.
/// The returned handle holds a lock on the file, which tells
/// [`remove_stale_copies`] that it is in use: unlock it once the temporary name
/// is gone.
fn write_beside(path: &Path, content: &[u8]) -> io::Result<(PathBuf, File)> {
    static WRITES: AtomicU64 = AtomicU64::new(0);

    for _ in 0..TEMPORARY_NAME_TRIES {
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(format!(
            ".{}.{}.tmp",
            std::process::id(),
            WRITES.fetch_add(1, Ordering::Relaxed)
        ));
        let tmp = PathBuf::from(tmp);
        let mut file = match options(OpenOptions::new().write(true).create_new(true)).open(&tmp) {
            Ok(file) => file,
            // Left by an earlier process that had this one's id.
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        // A file system without locks does not stop the write: the clean-up
        // cannot lock the file either, and leaves it.
        let _ = file.lock();
        if let Err(e) = file.write_all(content).and_then(|()| file.sync_all()) {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        return Ok((tmp, file));
    }
    Err(io::Error::other("no free name for a temporary file"))
}

/// The name of the file that the temporary file `name` was written for:
/// [`write_beside`] adds `.<pid>.<n>.tmp` to it, and hodl 0.8.0 added `.tmp` to
/// a vault's and a cache's.
fn temporary_of(name: &str) -> Option<&str> {
    let rest = name.strip_suffix(".tmp")?;
    let number = |text: &str| text.parse::<u64>().is_ok();
    let numbered = rest.rsplit_once('.').and_then(|(rest, n)| {
        let (file, pid) = rest.rsplit_once('.')?;
        (number(n) && number(pid)).then_some(file)
    });
    Some(numbered.unwrap_or(rest))
}

fn link_error() -> io::Error {
    io::Error::other("a link, which is left as it is")
}

/// Remove the temporary copies of a vault that a write cut short left in
/// `wallets/`: those that hold what their vault does, byte for byte, and that
/// nobody holds. A writer holds an exclusive lock on its temporary file, which
/// the system drops when the process ends.
///
/// Returns every other copy, and what could not be checked or removed, for the
/// caller to warn of.
pub fn remove_stale_copies(data_root: &Path) -> Vec<(PathBuf, io::Error)> {
    let wallets = data_root.join("wallets");
    let mut failed = Vec::new();
    let entries = match fs::read_dir(&wallets) {
        Ok(entries) => entries,
        Err(e) => {
            if e.kind() != ErrorKind::NotFound {
                failed.push((wallets, e));
            }
            return failed;
        }
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(vault) = name.to_str().and_then(temporary_of) else {
            continue;
        };
        if !vault.ends_with(".vault") {
            continue;
        }
        if let Err(e) = remove_unheld(&entry.path(), &wallets.join(vault)) {
            failed.push((entry.path(), e));
        }
    }
    failed
}

/// Remove the temporary file at `path`, unless its writer still holds it. It
/// goes only where `vault` is a file of its own that holds the same: any other
/// may be a vault that is nowhere else.
fn remove_unheld(path: &Path, vault: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.is_symlink() {
        return Err(link_error());
    }
    if !metadata.is_file() {
        return Ok(());
    }
    let mut file = OpenOptions::new().read(true).write(true).open(path)?;
    match file.try_lock() {
        Ok(()) => {}
        // Its writer is at work.
        Err(TryLockError::WouldBlock) => return Ok(()),
        Err(TryLockError::Error(e)) => return Err(e),
    }
    let mut copy = Vec::new();
    file.read_to_end(&mut copy)?;
    // Unlocked before the vault is read: the copy may be the vault by a second
    // name, which Windows lets no other handle read while it is locked.
    file.unlock()?;
    match fs::symlink_metadata(vault) {
        Ok(found) if found.is_file() => {}
        // Read through a link, the copy could be compared with itself.
        Ok(_) => {
            return Err(io::Error::other(
                "its vault is not a regular file, so it is kept",
            ));
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return Err(io::Error::other(
                "its vault is not there, so it is kept: it may be the only copy",
            ));
        }
        Err(e) => return Err(e),
    }
    if fs::read(vault)? != copy {
        return Err(io::Error::other("not the same as its vault, so it is kept"));
    }
    fs::remove_file(path)
}

/// Take the access of the group and of others from what an earlier hodl, or a
/// copy, left them in `data_root`: the log, the pinned certificates, `wallets/`
/// and `cache/` with what they hold. The directory itself too with `root_too`,
/// which is for hodl's own: one the user named keeps its mode.
///
/// Only what bears a name of hodl's is touched, and `wallets/`, `cache/` and a
/// wallet's directory in it only where they hold nothing else. A link is not
/// followed.
///
/// Returns what was not narrowed, links included, for the caller to warn of.
/// Does nothing on Windows.
#[cfg(unix)]
pub fn restrict(data_root: &Path, root_too: bool) -> Vec<(PathBuf, io::Error)> {
    let mut failed = Vec::new();
    if root_too {
        narrow(data_root, &mut failed);
    }
    for name in ["hodl.log", "known_hosts.toml", "known_hosts.lock"] {
        narrow(&data_root.join(name), &mut failed);
    }
    narrow_dir(&data_root.join("wallets"), Holds::WalletFiles, &mut failed);
    narrow_dir(&data_root.join("cache"), Holds::WalletCaches, &mut failed);
    failed
}

/// Windows has no modes to narrow: see the module's doc.
#[cfg(not(unix))]
pub fn restrict(_data_root: &Path, _root_too: bool) -> Vec<(PathBuf, io::Error)> {
    Vec::new()
}

/// [`restrict`] for files of hodl's outside its data directory.
#[cfg(unix)]
pub fn restrict_files(paths: &[PathBuf]) -> Vec<(PathBuf, io::Error)> {
    let mut failed = Vec::new();
    for path in paths {
        narrow(path, &mut failed);
    }
    failed
}

/// Windows has no modes to narrow: see the module's doc.
#[cfg(not(unix))]
pub fn restrict_files(_paths: &[PathBuf]) -> Vec<(PathBuf, io::Error)> {
    Vec::new()
}

/// What a directory of hodl's holds.
#[cfg(unix)]
#[derive(Clone, Copy)]
enum Holds {
    /// `wallets/`.
    WalletFiles,
    /// `cache/`: a directory for each wallet.
    WalletCaches,
    /// One of those.
    CacheFiles,
}

/// [`restrict`] the file or directory at `path` alone.
#[cfg(unix)]
fn narrow(path: &Path, failed: &mut Vec<(PathBuf, io::Error)>) {
    if let Err(e) = try_narrow(path)
        && e.kind() != ErrorKind::NotFound
    {
        failed.push((path.to_path_buf(), e));
    }
}

#[cfg(unix)]
fn try_narrow(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let metadata = fs::symlink_metadata(path)?;
    if metadata.is_symlink() {
        return Err(link_error());
    }
    // A device or a pipe by one of hodl's names is left as it is.
    if !(metadata.is_dir() || metadata.is_file()) {
        return Ok(());
    }
    let mut permissions = metadata.permissions();
    let mode = permissions.mode();
    if mode & 0o077 != 0 {
        permissions.set_mode(mode & !0o077);
        fs::set_permissions(path, permissions)?;
    }
    Ok(())
}

/// [`restrict`] what is hodl's in the directory at `dir`, and `dir` itself if
/// it holds that and nothing else. Returns whether nothing else is in it.
#[cfg(unix)]
fn narrow_dir(dir: &Path, holds: Holds, failed: &mut Vec<(PathBuf, io::Error)>) -> bool {
    match try_narrow_dir(dir, holds, failed) {
        Ok(only_ours) => only_ours,
        Err(e) => {
            if e.kind() != ErrorKind::NotFound {
                failed.push((dir.to_path_buf(), e));
            }
            false
        }
    }
}

#[cfg(unix)]
fn try_narrow_dir(
    dir: &Path,
    holds: Holds,
    failed: &mut Vec<(PathBuf, io::Error)>,
) -> io::Result<bool> {
    let metadata = fs::symlink_metadata(dir)?;
    if metadata.is_symlink() {
        return Err(link_error());
    }
    if !metadata.is_dir() {
        return Ok(false);
    }
    let (mut empty, mut only_ours) = (true, true);
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let (path, kind) = (entry.path(), entry.file_type()?);
        let name = entry.file_name();
        let file = name.to_str().unwrap_or_default();
        let written = temporary_of(file).unwrap_or(file);
        let ours = match holds {
            Holds::WalletCaches => {
                // Nothing is done to a link but to report it.
                if kind.is_symlink() {
                    narrow(&path, failed);
                }
                kind.is_dir() && narrow_dir(&path, Holds::CacheFiles, failed)
            }
            Holds::WalletFiles => {
                !kind.is_dir() && (written.ends_with(".vault") || written.ends_with(".meta.toml"))
            }
            Holds::CacheFiles => !kind.is_dir() && written.ends_with(".cache"),
        };
        if ours && !matches!(holds, Holds::WalletCaches) {
            narrow(&path, failed);
        }
        empty = false;
        only_ours &= ours;
    }
    if only_ours && !empty {
        try_narrow(dir)?;
    }
    Ok(only_ours)
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    /// A file at `path` under `root`, and the directories above it.
    fn put(root: &Path, path: &str) -> PathBuf {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "x").unwrap();
        path
    }

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;

        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[cfg(unix)]
    fn set_mode(path: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;

        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn a_file_system_without_links_still_takes_no_file_over() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("w.vault");
        let no_links = || -> io::Result<()> { Err(ErrorKind::Unsupported.into()) };

        let tmp = put(dir.path(), "first.tmp");
        rename_unlinked(&tmp, &path, no_links()).unwrap();
        assert!(!tmp.exists());

        let tmp = put(dir.path(), "second.tmp");
        fs::write(&tmp, "second").unwrap();
        let err = rename_unlinked(&tmp, &path, no_links()).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&path).unwrap(), b"x");
    }

    #[test]
    fn a_taken_temporary_name_is_passed_over() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("w.vault");
        // As an earlier process of this id left them: more names than the
        // tests have used up by now.
        let pid = std::process::id();
        let taken: Vec<PathBuf> = (0..50)
            .map(|n| put(dir.path(), &format!("w.vault.{pid}.{n}.tmp")))
            .collect();

        create(&path, b"vault").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"vault");
        assert!(taken.iter().all(|left| left.exists()));
    }

    #[test]
    fn a_temporary_file_is_locked_while_it_is_written() {
        let dir = TempDir::new().unwrap();
        let (tmp, _held) = write_beside(&dir.path().join("w.vault"), b"vault").unwrap();
        let other = OpenOptions::new().write(true).open(&tmp).unwrap();
        assert!(matches!(other.try_lock(), Err(TryLockError::WouldBlock)));
    }

    #[test]
    fn stale_copies_of_a_vault_are_removed() {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        let vault = put(root, "wallets/w.vault");
        // As a crash between the link and the unlink leaves it.
        let linked = root.join("wallets/w.vault.4.0.tmp");
        fs::hard_link(&vault, &linked).unwrap();
        let stale = [
            put(root, "wallets/w.vault.1.0.tmp"),
            put(root, "wallets/w.vault.tmp"),
            linked,
        ];
        // Without its vault, a copy may be all there is, and so may one that is
        // not the same as the file of the vault's name.
        let alone = put(root, "wallets/gone.vault.1.0.tmp");
        let differing = put(root, "wallets/w.vault.3.0.tmp");
        fs::write(&differing, "another vault").unwrap();
        let mut kept = vec![alone, differing];
        // A vault that is a link to the copy holds nothing of its own.
        #[cfg(unix)]
        {
            let only = put(root, "wallets/v.vault.tmp");
            std::os::unix::fs::symlink(&only, root.join("wallets/v.vault")).unwrap();
            kept.push(only);
        }
        kept.sort();
        let held = put(root, "wallets/w.vault.2.0.tmp");
        let writer = OpenOptions::new().write(true).open(&held).unwrap();
        writer.lock().unwrap();

        let left = remove_stale_copies(root);
        let mut reported: Vec<PathBuf> = left.into_iter().map(|(path, _)| path).collect();
        reported.sort();
        assert!(stale.iter().all(|copy| !copy.exists()));
        assert!(kept.iter().all(|copy| copy.exists()) && held.exists());
        assert_eq!(reported, kept);
    }

    #[cfg(unix)]
    #[test]
    fn only_what_hodl_names_is_narrowed() {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        let ours = [
            "wallets/w.vault",
            "wallets/w.meta.toml",
            "cache/w/btc.cache",
            "cache/w/btc.cache.tmp",
        ];
        let others = ["wallets/notes.txt", "cache/theirs/data.bin"];
        for file in ours.iter().chain(&others) {
            set_mode(&put(root, file), 0o644);
        }
        for path in ["wallets", "cache", "cache/theirs", "cache/w"] {
            set_mode(&root.join(path), 0o755);
        }

        assert!(restrict(root, false).is_empty());
        for file in ours {
            assert_eq!(mode(&root.join(file)), 0o600, "{file}");
        }
        for file in others {
            assert_eq!(mode(&root.join(file)), 0o644, "{file}");
        }
        assert_eq!(mode(&root.join("cache/w")), 0o700);
        for path in ["wallets", "cache", "cache/theirs"] {
            assert_eq!(mode(&root.join(path)), 0o755, "{path}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_left_as_it_is_and_reported() {
        use std::os::unix::fs::symlink;

        let dir = TempDir::new().unwrap();
        let root = dir.path().join("data");
        let outside = put(dir.path(), "outside/file");
        let theirs = put(dir.path(), "theirs/w/btc.cache");
        set_mode(&outside, 0o644);
        set_mode(&theirs, 0o644);
        fs::create_dir_all(root.join("wallets")).unwrap();
        let links = [root.join("wallets/w.vault"), root.join("cache")];
        symlink(&outside, &links[0]).unwrap();
        symlink(dir.path().join("theirs"), &links[1]).unwrap();

        let failed = restrict(&root, false);
        let reported: Vec<&PathBuf> = failed.iter().map(|(path, _)| path).collect();
        assert_eq!(reported, links.iter().collect::<Vec<_>>());
        assert_eq!(mode(&outside), 0o644);
        assert_eq!(mode(&theirs), 0o644);
    }
}
