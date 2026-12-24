//! The Unix domain socket behind the local MCP server.
//!
//! It lives in a folder only this user can open, below the per-user cache
//! folder that macOS names. TMPDIR would not do: an assistant may start the
//! bridge with another environment, and macOS cleans that folder.
//!
//! A lock file next to the socket says who owns it. Only its holder removes
//! or makes the socket, so a second Sup cannot take over a live one, and a
//! socket that a crash left behind does not block the next start.

use std::{
    ffi::OsStr,
    fs::{DirBuilder, File, OpenOptions},
    io::{self, ErrorKind},
    os::{
        fd::{AsFd, AsRawFd},
        unix::{
            ffi::OsStrExt,
            fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
            net::{UnixListener, UnixStream},
        },
    },
    path::{Path, PathBuf},
};

/// The longest socket path: `sun_path` holds 104 bytes with its NUL.
const LONGEST: usize = 103;
const FOLDER: &str = "sup-mcp";

/// The socket called `name`, or an empty path when macOS names no cache
/// folder. [`claim`] and [`connect`] refuse that one.
pub fn address(name: &str) -> PathBuf {
    match cache_dir() {
        Some(dir) => dir.join(FOLDER).join(format!("{name}.sock")),
        None => PathBuf::new(),
    }
}

/// `/var/folders/…/C/`, the same for every process of this user.
fn cache_dir() -> Option<PathBuf> {
    let mut buf = [0u8; libc::PATH_MAX as usize];
    // SAFETY: macOS writes at most `buf.len()` bytes, with a NUL.
    let n = unsafe {
        libc::confstr(
            libc::_CS_DARWIN_USER_CACHE_DIR,
            buf.as_mut_ptr().cast(),
            buf.len(),
        )
    };
    let text = buf.get(..n.checked_sub(1)?)?;
    let dir = PathBuf::from(OsStr::from_bytes(text));
    dir.is_absolute().then_some(dir)
}

/// One spelling for every way to write a folder: relative, through a
/// symlink or a firmlink, in another case or with a slash at the end. Parts
/// that do not exist yet stay as given.
pub fn spelling(path: &Path) -> PathBuf {
    let path = std::path::absolute(path).unwrap_or_else(|_| path.into());
    let mut at = path.as_path();
    let mut missing = vec![];
    loop {
        if let Some(real) = on_disk(at) {
            return missing.iter().rev().fold(real, |p, part| p.join(part));
        }
        let (Some(up), Some(name)) = (at.parent(), at.file_name()) else {
            return path;
        };
        missing.push(name);
        at = up;
    }
}

/// The path macOS keeps for an existing file. `realpath` leaves firmlinks
/// such as /System/Volumes/Data in place, and this does not.
fn on_disk(path: &Path) -> Option<PathBuf> {
    let file = File::open(path).ok()?;
    let mut buf = [0u8; libc::PATH_MAX as usize];
    // SAFETY: F_GETPATH writes at most PATH_MAX bytes, with a NUL.
    let got = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETPATH, buf.as_mut_ptr()) };
    let text = buf.split(|b| *b == 0).next()?;
    (got == 0 && !text.is_empty()).then(|| PathBuf::from(OsStr::from_bytes(text)))
}

fn me() -> u32 {
    // SAFETY: takes nothing and cannot fail.
    unsafe { libc::geteuid() }
}

/// Whether the process at the other end runs as this user. macOS keeps the
/// answer from the moment the two connected.
pub fn same_user(stream: &impl AsFd) -> io::Result<bool> {
    let (mut uid, mut gid) = (0, 0);
    // SAFETY: a borrowed descriptor and two places to write.
    let got = unsafe { libc::getpeereid(stream.as_fd().as_raw_fd(), &mut uid, &mut gid) };
    if got != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(uid == me())
}

fn refuse(message: String) -> io::Error {
    io::Error::new(ErrorKind::PermissionDenied, message)
}

/// The socket's folder, once it is a real folder that only this user can
/// open.
fn private_folder(socket: &Path) -> io::Result<&Path> {
    let bad = |m| io::Error::new(ErrorKind::InvalidInput, m);
    if socket.as_os_str().is_empty() {
        return Err(bad("macOS named no folder for Sup's socket"));
    }
    if socket.as_os_str().len() > LONGEST {
        return Err(bad("the path of Sup's socket is too long for macOS"));
    }
    let folder = socket.parent().ok_or_else(|| bad("not a socket path"))?;
    // Does not follow a symlink.
    let m = folder.symlink_metadata()?;
    if !m.is_dir() || m.uid() != me() || m.mode() & 0o077 != 0 {
        return Err(refuse(format!(
            "{} is not a folder that only you can open. Delete it, then try again",
            folder.display()
        )));
    }
    Ok(folder)
}

fn lock_file(socket: &Path) -> PathBuf {
    socket.with_extension("lock")
}

/// Holds an address. Dropping it removes the socket and frees the address.
pub struct Claim {
    socket: PathBuf,
    lock: File,
    /// Whether the socket there was made here.
    bound: bool,
}

impl Claim {
    /// Whether the lock file at the address is still the one held here.
    fn current(&self) -> bool {
        match (
            self.lock.metadata(),
            lock_file(&self.socket).symlink_metadata(),
        ) {
            (Ok(a), Ok(b)) => (a.dev(), a.ino()) == (b.dev(), b.ino()),
            _ => false,
        }
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        if self.current() {
            if self.bound {
                let _ = std::fs::remove_file(&self.socket);
            }
            let _ = std::fs::remove_file(lock_file(&self.socket));
        }
        // Closing the file would do, unless a child that is starting right
        // now still shares it.
        // SAFETY: a lock on a descriptor this process owns.
        unsafe { libc::flock(self.lock.as_raw_fd(), libc::LOCK_UN) };
    }
}

/// Take an address and listen on it. Fails while another process holds it.
/// Keep the [`Claim`] as long as the listener.
pub fn claim(socket: &Path) -> io::Result<(UnixListener, Claim)> {
    if let Some(folder) = socket.parent().filter(|f| !f.as_os_str().is_empty()) {
        match DirBuilder::new().mode(0o700).create(folder) {
            Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(e),
            _ => {}
        }
    }
    private_folder(socket)?;
    let mut claim = loop {
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(lock_file(socket))?;
        // SAFETY: a lock on a descriptor this process owns.
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            let e = io::Error::last_os_error();
            return Err(if e.kind() == ErrorKind::WouldBlock {
                io::Error::new(
                    ErrorKind::AddrInUse,
                    "another Sup already serves this data folder",
                )
            } else {
                e
            });
        }
        let claim = Claim {
            socket: socket.into(),
            lock,
            bound: false,
        };
        // The last holder may have removed the file between the two steps.
        if claim.current() {
            break claim;
        }
    };
    // The lock is held, so a socket here is left over from a crash.
    match socket.symlink_metadata() {
        Ok(m) if m.file_type().is_socket() => std::fs::remove_file(socket)?,
        Ok(_) => {
            return Err(io::Error::new(
                ErrorKind::AlreadyExists,
                format!("{} is not a socket", socket.display()),
            ));
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    // Between these two steps the folder alone keeps other users out.
    let listener = UnixListener::bind(socket)?;
    claim.bound = true;
    std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600))?;
    Ok((listener, claim))
}

/// Connect to the Sup at an address. The process there runs as this user,
/// or this fails with [`ErrorKind::PermissionDenied`] before anything is
/// sent. [`ErrorKind::WouldBlock`] means Sup is there but takes no more
/// connections right now.
pub fn connect(socket: &Path) -> io::Result<UnixStream> {
    private_folder(socket)?;
    let stream = UnixStream::connect(socket).map_err(|e| {
        // A full queue and a dead socket look the same. The lock tells.
        if e.kind() == ErrorKind::ConnectionRefused && super::locked(&lock_file(socket)) {
            ErrorKind::WouldBlock.into()
        } else {
            e
        }
    })?;
    if !same_user(&stream)? {
        return Err(refuse("another user of this Mac serves it".into()));
    }
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        os::unix::fs::symlink,
    };

    /// A short folder of this test's own, since /var/folders paths are long.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let dir = PathBuf::from(format!("/tmp/sup-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir(&dir).unwrap();
            Self(dir)
        }

        fn socket(&self) -> PathBuf {
            self.0.join("m/a.sock")
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn mode(path: &Path) -> u32 {
        path.symlink_metadata().unwrap().mode() & 0o777
    }

    #[test]
    fn the_address_is_short_and_does_not_follow_tmpdir() {
        let a = address("mock-0123456789abcdef");
        assert!(a.is_absolute() && a.as_os_str().len() <= LONGEST, "{a:?}");
        assert!(a.parent().unwrap().ends_with(FOLDER));
        assert!(!a.starts_with(std::env::temp_dir()), "{a:?}");
    }

    #[test]
    fn only_this_user_can_reach_the_socket() {
        let f = Folder::new("mode");
        let (listener, claim) = claim(&f.socket()).unwrap();
        assert_eq!(mode(&f.0.join("m")), 0o700);
        assert_eq!(mode(&f.socket()), 0o600);
        assert_eq!(mode(&lock_file(&f.socket())), 0o600);
        let mut near = connect(&f.socket()).unwrap();
        let (mut far, _) = listener.accept().unwrap();
        assert!(same_user(&near).unwrap() && same_user(&far).unwrap());
        near.write_all(b"hi").unwrap();
        let mut got = [0; 2];
        far.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"hi");
        drop(claim);
        // Nothing stays behind.
        assert_eq!(std::fs::read_dir(f.0.join("m")).unwrap().count(), 0);
        assert_eq!(
            connect(&f.socket()).unwrap_err().kind(),
            ErrorKind::NotFound
        );
    }

    #[test]
    fn a_second_claim_fails_and_leaves_the_first_alone() {
        let f = Folder::new("second");
        let first = claim(&f.socket()).unwrap();
        for _ in 0..3 {
            let e = claim(&f.socket()).map(|_| ()).unwrap_err();
            assert_eq!(e.kind(), ErrorKind::AddrInUse, "{e}");
        }
        connect(&f.socket()).unwrap();
        // Off and on again, many times and at once.
        drop(first);
        for _ in 0..200 {
            claim(&f.socket()).unwrap();
        }
    }

    #[test]
    fn a_socket_left_by_a_crash_is_replaced_and_other_files_are_not() {
        let f = Folder::new("stale");
        drop(claim(&f.socket()).unwrap());
        // As after a crash: a dead socket and a lock file nobody holds.
        drop(UnixListener::bind(f.socket()).unwrap());
        std::fs::write(lock_file(&f.socket()), "").unwrap();
        assert_eq!(
            connect(&f.socket()).unwrap_err().kind(),
            ErrorKind::ConnectionRefused
        );
        let live = claim(&f.socket()).unwrap();
        connect(&f.socket()).unwrap();
        drop(live);

        std::fs::write(f.socket(), "mine").unwrap();
        assert!(claim(&f.socket()).is_err());
        assert_eq!(std::fs::read(f.socket()).unwrap(), b"mine");
    }

    #[test]
    fn a_full_queue_is_busy_not_closed() {
        let f = Folder::new("busy");
        let _live = claim(&f.socket()).unwrap();
        let mut open = vec![];
        let e = loop {
            assert!(open.len() < 10_000, "the queue never filled");
            match connect(&f.socket()) {
                Ok(s) => open.push(s),
                Err(e) => break e,
            }
        };
        assert_eq!(e.kind(), ErrorKind::WouldBlock, "{e}");
    }

    #[test]
    fn a_shared_or_linked_folder_is_refused() {
        let f = Folder::new("folder");
        let dir = f.0.join("m");
        let refused = |what: &str| {
            for e in [
                claim(&f.socket()).map(|_| ()).unwrap_err(),
                connect(&f.socket()).unwrap_err(),
            ] {
                assert_eq!(e.kind(), ErrorKind::PermissionDenied, "{what}: {e}");
            }
        };
        std::fs::create_dir(&dir).unwrap();
        for open in [0o750, 0o705, 0o710, 0o701, 0o777] {
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(open)).unwrap();
            refused(&format!("{open:o}"));
        }
        std::fs::remove_dir(&dir).unwrap();
        // A private folder, but reached through a link.
        let real = f.0.join("real");
        DirBuilder::new().mode(0o700).create(&real).unwrap();
        symlink(&real, &dir).unwrap();
        refused("link");
        std::fs::remove_file(&dir).unwrap();
        std::fs::write(&dir, "").unwrap();
        refused("file");
        assert_eq!(std::fs::read_dir(&real).unwrap().count(), 0);
        // Root owns this one.
        let e = connect(Path::new("/private/var/root/a.sock")).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::PermissionDenied);
    }

    #[test]
    fn an_overlong_or_missing_path_is_an_error() {
        let f = Folder::new("long");
        for bad in [f.0.join("m").join("x".repeat(120)), PathBuf::new()] {
            for e in [
                claim(&bad).map(|_| ()).unwrap_err(),
                connect(&bad).unwrap_err(),
            ] {
                assert_eq!(e.kind(), ErrorKind::InvalidInput, "{e}");
            }
        }
    }

    #[test]
    fn every_spelling_of_a_folder_is_one() {
        let f = Folder::new("spell");
        let dir = f.0.join("Données");
        std::fs::create_dir(&dir).unwrap();
        symlink(&dir, f.0.join("link")).unwrap();
        let one = spelling(&dir);
        assert!(one.starts_with("/private/tmp"), "{one:?}");
        let base = f.0.display();
        for same in [
            format!("{base}/Données/"),
            format!("{base}//./Données"),
            format!("{base}/link"),
            format!("{base}/link/../Données"),
            // Another case, then a decomposed é.
            format!("{base}/DONNÉES"),
            format!("{base}/Donne\u{301}es"),
            format!("/private{base}/Données"),
            format!("/System/Volumes/Data/private{base}/Données"),
        ] {
            assert_eq!(spelling(Path::new(&same)), one, "{same}");
        }
        assert_ne!(spelling(&f.0), one);
        // Before the folder exists, the address is already the final one.
        let later = f.0.join("later/deeper/");
        let before = spelling(&later);
        std::fs::create_dir_all(&later).unwrap();
        assert_eq!(spelling(&later), before);
        // Relative to where the process runs.
        let here = std::env::current_dir().unwrap();
        assert_eq!(spelling(Path::new("src")), spelling(&here.join("src")));
        assert_eq!(spelling(Path::new("")), PathBuf::new());
    }
}
