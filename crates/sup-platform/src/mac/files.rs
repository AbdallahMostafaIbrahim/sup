//! Checks for a path that came from outside, such as from an assistant.

use std::{
    ffi::{CString, OsStr, OsString},
    io,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Component, Path, PathBuf},
};

/// Folders of the root volume that hold no plain files: devices, which
/// include this process's open files, access by file number, folders that
/// contact a server when opened, and prefixes that change how macOS reads
/// the rest of the path.
const SPECIAL: [&str; 6] = ["dev", ".vol", "net", "network", ".nofollow", ".resolve"];
/// Gives access to the parts of a file, below the file itself.
const FORK: &str = "..namedfork";
/// The most symlinks to follow, as macOS does.
const LINKS: usize = 32;

/// Why a path does not lead to a plain file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// Nothing is there, or this user may not look.
    Missing,
    /// It goes through a device, a named fork or an automount.
    Special,
}

/// The volume ignores case, so `/DEV` is `/dev`. Through capitals first,
/// since some letters, such as the Kelvin sign, only meet there.
fn fold(part: &OsStr) -> String {
    part.to_string_lossy().to_uppercase().to_lowercase()
}

fn special(path: &Path) -> bool {
    let parts: Vec<String> = path
        .components()
        .filter(|c| matches!(c, Component::Normal(_)))
        .map(|c| fold(c.as_os_str()))
        .collect();
    let parts = parts.iter().map(String::as_str).collect::<Vec<_>>();
    // The writable volume shows the same folders at its own place.
    let top = match parts.as_slice() {
        ["system", "volumes", "data", rest @ ..] => rest,
        all => all,
    };
    top.first().is_some_and(|t| SPECIAL.contains(t)) || parts.contains(&FORK)
}

/// Whether `dir` belongs to the automounter or to /dev, whatever its path.
fn special_volume(dir: &Path) -> bool {
    let Ok(dir) = CString::new(dir.as_os_str().as_bytes()) else {
        return true;
    };
    // SAFETY: zero is a valid bit pattern for this plain struct, and the
    // path is NUL-terminated.
    let mut s: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statfs(dir.as_ptr(), &mut s) } != 0 {
        return true;
    }
    let is = |name: &[u8]| {
        s.f_fstypename
            .iter()
            .map(|c| *c as u8)
            .take_while(|c| *c != 0)
            .eq(name.iter().copied())
    };
    is(b"autofs") || is(b"devfs")
}

/// Follow `path` to its real place. Each step is checked before macOS sees
/// it, symlinks included, so nothing special is ever opened or mounted.
pub fn resolve(path: &Path) -> Result<PathBuf, Refused> {
    let steps = |p: &Path| -> Vec<OsString> {
        p.components()
            .rev()
            .filter(|c| matches!(c, Component::Normal(_) | Component::ParentDir))
            .map(|c| c.as_os_str().to_owned())
            .collect()
    };
    if !path.is_absolute() {
        return Err(Refused::Missing);
    }
    let mut left = steps(path);
    if left.iter().any(|p| fold(p) == FORK) {
        return Err(Refused::Special);
    }
    let (mut at, mut links) = (PathBuf::from("/"), 0);
    while let Some(part) = left.pop() {
        if part == ".." {
            at.pop();
            continue;
        }
        let next = at.join(&part);
        if special(&next) || special_volume(&at) {
            return Err(Refused::Special);
        }
        let meta = next.symlink_metadata().map_err(|_| Refused::Missing)?;
        if !meta.is_symlink() {
            at = next;
            continue;
        }
        links += 1;
        if links > LINKS {
            return Err(Refused::Missing);
        }
        let to = next.read_link().map_err(|_| Refused::Missing)?;
        if to.is_absolute() {
            at = "/".into();
        }
        left.extend(steps(&to));
    }
    // The spelling on disk, checked once more.
    let real = at.canonicalize().map_err(|_| Refused::Missing)?;
    if special(&real) {
        return Err(Refused::Special);
    }
    Ok(real)
}

/// Whether `file`, a real path, lies in `folder`. Compares the folders
/// themselves and not their names, so no spelling hides one.
pub fn inside(file: &Path, folder: &Path) -> io::Result<bool> {
    let id = |p: &Path| p.metadata().map(|m| (m.dev(), m.ino()));
    let folder = id(folder)?;
    for up in file.ancestors() {
        if id(up)? == folder {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn special_places_are_known_in_every_spelling() {
        for bad in [
            "/dev/fd/3",
            "/DEV/fd/3",
            "//dev//null",
            "/.vol/16777234/2",
            "/net/host/a",
            "/Network/Servers/a",
            "/NETWORK/a",
            "/networ\u{212a}/a",
            "/.nofollow/private/tmp/a",
            "/.resolve/1/private/tmp/a",
            "/System/Volumes/Data/net/host/a",
            "/system/volumes/DATA/Network/a",
            "/Users/me/a.txt/..namedfork/rsrc",
            "/Users/me/a.txt/..NamedFork/data",
        ] {
            assert!(special(Path::new(bad)), "{bad}");
        }
        for good in [
            "/Users/me/dev/a",
            "/Volumes/net/a",
            "/Users/me/Network/a",
            "/network.txt",
            "/System/Volumes/Data/Users/me/net",
        ] {
            assert!(!special(Path::new(good)), "{good}");
        }
    }

    #[test]
    fn devices_and_automounts_are_known_by_their_volume() {
        assert!(special_volume(Path::new("/dev")));
        assert!(!special_volume(Path::new("/")));
        assert!(!special_volume(&std::env::temp_dir()));
        // `/home` is an automount on a normal Mac.
        let home = Path::new("/System/Volumes/Data/home");
        if special_volume(home) {
            assert_eq!(resolve(Path::new("/home/a/b")), Err(Refused::Special));
        }
    }
}
