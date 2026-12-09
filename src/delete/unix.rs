use std::ffi::OsStr;
use std::io;
use std::path::Path;

use cap_std::fs::Dir;
use rustix::fs::CWD;

fn move_exclusive(parent: &Dir, name: &OsStr, destination: &Path) -> io::Result<()> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let result = rustix::fs::renameat_with(
        parent,
        name,
        CWD,
        destination,
        rustix::fs::RenameFlags::NOREPLACE,
    );
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let result = {
        // POSIX rename can replace a destination. Reserve the name with an
        // empty object of the correct type while we own the .trashinfo file.
        use std::{
            fs,
            os::unix::fs::{DirBuilderExt, OpenOptionsExt},
        };
        let directory = parent.symlink_metadata(name)?.is_dir();
        if directory {
            fs::DirBuilder::new().mode(0o700).create(destination)?;
        } else {
            fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(destination)?;
        }
        let result = rustix::fs::renameat(parent, name, CWD, destination);
        if result.is_err() {
            if directory {
                fs::remove_dir(destination)?;
            } else {
                fs::remove_file(destination)?;
            }
        }
        result
    };
    result.map_err(|e| {
        if e == rustix::io::Errno::XDEV {
            io::Error::other(
                "item is on a different volume than your Trash — use D to delete permanently",
            )
        } else {
            e.into()
        }
    })
}

#[cfg(target_os = "macos")]
pub(super) fn trash(parent: &Dir, name: &OsStr, _path: &Path) -> io::Result<()> {
    let trash = std::env::home_dir()
        .ok_or_else(|| io::Error::other("home directory unavailable"))?
        .join(".Trash");
    trash_macos(parent, name, &trash)
}

#[cfg(target_os = "macos")]
fn trash_macos(parent: &Dir, name: &OsStr, trash: &Path) -> io::Result<()> {
    for i in 1..=10000 {
        let mut candidate = name.to_owned();
        if i > 1 {
            candidate.push(format!(" {i}"));
        }
        match move_exclusive(parent, name, &trash.join(candidate)) {
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::AlreadyExists | io::ErrorKind::DirectoryNotEmpty
                ) =>
            {
                continue;
            }
            result => return result,
        }
    }
    Err(io::Error::other("could not find a free name in the Trash"))
}

#[cfg(not(target_os = "macos"))]
pub(super) fn trash(parent: &Dir, name: &OsStr, path: &Path) -> io::Result<()> {
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::home_dir().map(|p| p.join(".local/share")))
        .ok_or_else(|| io::Error::other("home trash unavailable"))?;
    trash_freedesktop(parent, name, path, &data_home.join("Trash"))
}

#[cfg(not(target_os = "macos"))]
fn trash_freedesktop(parent: &Dir, name: &OsStr, path: &Path, trash: &Path) -> io::Result<()> {
    use percent_encoding::{NON_ALPHANUMERIC, percent_encode};
    use std::{
        fs,
        io::Write,
        os::unix::{
            ffi::OsStrExt,
            fs::{DirBuilderExt, OpenOptionsExt},
        },
    };

    let info = trash.join("info");
    let files = trash.join("files");
    for directory in [&info, &files] {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(directory)?;
    }
    const PATH_ESCAPES: &percent_encoding::AsciiSet = &NON_ALPHANUMERIC
        .remove(b'/')
        .remove(b'-')
        .remove(b'_')
        .remove(b'.')
        .remove(b'~');
    let encoded = percent_encode(path.as_os_str().as_bytes(), PATH_ESCAPES);
    let date = jiff::Zoned::now().strftime("%Y-%m-%dT%H:%M:%S").to_string();
    for i in 1u64.. {
        let mut candidate = name.to_owned();
        if i > 1 {
            candidate.push(format!(".{i}"));
        }
        let mut info_name = candidate.clone();
        info_name.push(".trashinfo");
        let record = info.join(info_name);
        let mut file = match fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&record)
        {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            result => result?,
        };
        let result = writeln!(file, "[Trash Info]\nPath={encoded}\nDeletionDate={date}")
            .and_then(|()| file.sync_all())
            .and_then(|()| move_exclusive(parent, name, &files.join(candidate)));
        if let Err(e) = result {
            fs::remove_file(record)?;
            if e.kind() == io::ErrorKind::AlreadyExists {
                continue;
            }
            return Err(e);
        }
        return Ok(());
    }
    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn same_named_trash_entries_survive() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("source");
        let trash = tmp.path().join("trash");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&trash).unwrap();
        let dir = Dir::open_ambient_dir(&source, cap_std::ambient_authority()).unwrap();
        let name = OsStr::new("a b");
        let path = source.join(name);
        for content in ["first", "second"] {
            fs::write(&path, content).unwrap();
            #[cfg(target_os = "macos")]
            trash_macos(&dir, name, &trash).unwrap();
            #[cfg(not(target_os = "macos"))]
            trash_freedesktop(&dir, name, &path, &trash).unwrap();
            assert!(!path.exists());
        }
        #[cfg(target_os = "macos")]
        let (old, new) = (trash.join(name), trash.join("a b 2"));
        #[cfg(not(target_os = "macos"))]
        let (old, new) = {
            let info = fs::read_to_string(trash.join("info/a b.2.trashinfo")).unwrap();
            assert!(info.contains("a%20b\nDeletionDate="));
            let missing = OsStr::new("missing");
            assert!(trash_freedesktop(&dir, missing, &source.join(missing), &trash).is_err());
            assert!(!trash.join("info/missing.trashinfo").exists());
            (trash.join("files/a b"), trash.join("files/a b.2"))
        };
        assert_eq!(fs::read_to_string(old).unwrap(), "first");
        assert_eq!(fs::read_to_string(new).unwrap(), "second");
    }
}
