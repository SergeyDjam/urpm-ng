//! Advisory lock compatible with urpmi's `/var/lib/rpm/.RPMLOCK`.
//!
//! urpmi takes an exclusive `flock` on this file before a transaction and
//! reports the owning process when the lock is busy. rpm has its own database
//! lock; this one serializes urpmi/urpm-ng instances the same way.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};

/// Held for the duration of a transaction; dropping it releases the lock.
#[derive(Debug)]
pub struct RpmLock {
    file: File,
    path: PathBuf,
}

impl RpmLock {
    /// Lock file used by urpmi, relative to the target root.
    pub fn path_for(root: Option<&Path>) -> PathBuf {
        root.unwrap_or(Path::new("/")).join("var/lib/rpm/.RPMLOCK")
    }

    /// Acquire the exclusive lock.
    ///
    /// `wait` matches urpmi's `--wait-lock`: block until the lock is free.
    /// Without it a busy lock is reported as `WouldBlock` with the owner PID
    /// when it can be found in `/proc/locks`.
    pub fn acquire(root: Option<&Path>, wait: bool) -> io::Result<Self> {
        let path = Self::path_for(root);
        let file = match OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
        {
            Ok(file) => file,
            // urpmi falls back to read-only when it cannot create the lock
            // (for example in a read-only chroot).
            Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
                OpenOptions::new().read(true).open(&path)?
            }
            Err(err) => return Err(err),
        };

        let op = libc::LOCK_EX | if wait { 0 } else { libc::LOCK_NB };
        // SAFETY: `file` owns a valid descriptor for the duration of the call.
        if unsafe { libc::flock(file.as_raw_fd(), op) } != 0 {
            let err = io::Error::last_os_error();
            if !wait && is_would_block(&err) {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    locker_message(&file, &path),
                ));
            }
            return Err(err);
        }

        Ok(Self { file, path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for RpmLock {
    fn drop(&mut self) {
        // Closing the file releases the lock; unlock explicitly for clarity.
        // SAFETY: `self.file` still owns a valid descriptor here.
        let _ = unsafe { libc::flock(self.file.as_raw_fd(), libc::LOCK_UN) };
    }
}

fn is_would_block(err: &io::Error) -> bool {
    matches!(
        err.raw_os_error(),
        Some(code) if code == libc::EWOULDBLOCK || code == libc::EAGAIN
    )
}

fn locker_message(file: &File, path: &Path) -> String {
    if let Some(pid) = lock_owner(file) {
        let cmd = process_cmdline(pid);
        if cmd.is_empty() {
            return format!("rpm database is locked, process {pid} is already using it");
        }
        return format!("rpm database is locked, process {pid} is already using it ({cmd})");
    }
    format!(
        "rpm database is locked (another program is already using it: {})",
        path.display()
    )
}

fn lock_owner(file: &File) -> Option<u32> {
    let meta = file.metadata().ok()?;
    let dev = meta.dev();
    // urpmi formats the file id as "major:minor:inode" where
    // major = dev / 256 and minor = dev % 256.
    let file_id = format!("{:02x}:{:02x}:{}", dev / 256, dev % 256, meta.ino());
    let locks = std::fs::read_to_string("/proc/locks").ok()?;
    for line in locks.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() >= 6
            && fields[1] == "FLOCK"
            && fields[3] == "WRITE"
            && fields[5] == file_id.as_str()
        {
            return fields[4].parse().ok();
        }
    }
    None
}

fn process_cmdline(pid: u32) -> String {
    let bytes = match std::fs::read(format!("/proc/{pid}/cmdline")) {
        Ok(bytes) => bytes,
        Err(_) => return String::new(),
    };
    let mut cmd = String::from_utf8_lossy(&bytes).replace('\0', " ");
    while cmd.ends_with(' ') {
        cmd.pop();
    }
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_path_uses_root() {
        assert_eq!(
            RpmLock::path_for(Some(Path::new("/mnt/root"))),
            PathBuf::from("/mnt/root/var/lib/rpm/.RPMLOCK")
        );
        assert_eq!(
            RpmLock::path_for(None),
            PathBuf::from("/var/lib/rpm/.RPMLOCK")
        );
    }

    #[test]
    fn busy_lock_is_reported_and_released() {
        let dir = std::env::temp_dir().join(format!("urpm-lock-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("var/lib/rpm")).unwrap();

        let lock = RpmLock::acquire(Some(&dir), false).unwrap();
        let err = RpmLock::acquire(Some(&dir), false).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::WouldBlock);

        drop(lock);
        let _lock = RpmLock::acquire(Some(&dir), false).unwrap();

        let _ = std::fs::remove_dir_all(&dir);
    }
}
