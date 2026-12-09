use std::ffi::OsStr;
use std::io;
use std::path::Path;

use crate::fs::Dir;
#[cfg(unix)]
use cap_fs_ext::DirExt;

use crate::scan::open_directory;
use crate::tree::Kind;

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

pub const TRASH: &str = if cfg!(windows) {
    "Recycle Bin"
} else {
    "Trash"
};

pub fn delete(
    root: &Dir,
    root_path: &Path,
    relative: &Path,
    expected: Kind,
    permanent: bool,
) -> io::Result<()> {
    let name = relative
        .file_name()
        .ok_or_else(|| io::Error::other("select an item inside the scan root"))?;
    let parent = open_directory(root, relative.parent().unwrap())?;
    let meta = parent.symlink_metadata(name)?;
    if Kind::of(&meta) != expected {
        return Err(io::Error::other("item changed on disk — press r to rescan"));
    }

    if permanent {
        return remove(&parent, name, expected);
    }
    let path = root_path.join(relative);
    #[cfg(unix)]
    return unix::trash(&parent, name, &path);
    #[cfg(windows)]
    return windows::recycle(&path);
}

fn remove(parent: &Dir, name: &OsStr, kind: Kind) -> io::Result<()> {
    let remove_entry = || match kind {
        Kind::Directory => parent.remove_dir_all(name),
        _ => parent.remove_file_or_symlink(name),
    };
    match remove_entry() {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            make_removable(parent, name)?;
            remove_entry()
        }
        result => result,
    }
}

fn make_removable(parent: &Dir, name: &OsStr) -> io::Result<()> {
    let meta = parent.symlink_metadata(name)?;
    let kind = Kind::of(&meta);
    if kind == Kind::Link {
        return Ok(());
    }
    #[cfg(windows)]
    if meta.permissions().readonly() {
        let mut mode = meta.permissions();
        #[allow(clippy::permissions_set_readonly_false)] // Windows FILE_ATTRIBUTE_READONLY
        mode.set_readonly(false);
        parent.set_symlink_permissions(name, mode)?;
    }
    if kind == Kind::Directory {
        #[cfg(unix)]
        {
            use cap_std::fs::PermissionsExt;
            let mut mode = meta.permissions();
            mode.set_mode(mode.mode() | 0o700);
            parent.set_symlink_permissions(name, mode)?;
        }
        let dir = parent.open_dir_nofollow(name)?;
        for entry in dir.entries()? {
            make_removable(&dir, &entry?.file_name())?;
        }
    }
    Ok(())
}
