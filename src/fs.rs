use std::{io, path::Path};

#[cfg(unix)]
pub use cap_std::fs::{Dir, DirEntry, Metadata};

#[cfg(unix)]
pub fn open_root(path: &Path) -> io::Result<Dir> {
    Dir::open_ambient_dir(path, cap_std::ambient_authority())
}

#[cfg(windows)]
pub use std::fs::{DirEntry, Metadata};
#[cfg(windows)]
pub use win::Dir;

#[cfg(windows)]
pub fn open_root(path: &Path) -> io::Result<Dir> {
    Dir::open(path.to_owned())
}

#[cfg(windows)]
mod win {
    use std::{
        ffi::OsStr,
        fs, io,
        os::windows::fs::{MetadataExt, OpenOptionsExt},
        path::PathBuf,
    };
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };

    // Keep the verbatim path returned by canonicalize, including for UNC
    // shares. The live handle prevents renames/deletes during enumeration.
    pub struct Dir {
        path: PathBuf,
        handle: fs::File,
    }

    impl Dir {
        pub(super) fn open(path: PathBuf) -> io::Result<Self> {
            let handle = fs::OpenOptions::new()
                .access_mode(FILE_READ_ATTRIBUTES.0)
                .share_mode(FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0 | FILE_FLAG_BACKUP_SEMANTICS.0)
                .open(&path)?;
            let meta = handle.metadata()?;
            if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
                return Err(io::Error::other(
                    "expected a directory, path changed on disk",
                ));
            }
            Ok(Self { path, handle })
        }

        pub fn try_clone(&self) -> io::Result<Self> {
            Ok(Self {
                path: self.path.clone(),
                handle: self.handle.try_clone()?,
            })
        }

        pub fn entries(&self) -> io::Result<fs::ReadDir> {
            fs::read_dir(&self.path)
        }

        pub fn open_dir_nofollow(&self, name: &OsStr) -> io::Result<Self> {
            Self::open(self.path.join(name))
        }

        pub fn symlink_metadata(
            &self,
            name: impl AsRef<std::path::Path>,
        ) -> io::Result<fs::Metadata> {
            fs::symlink_metadata(self.path.join(name))
        }

        pub fn remove_dir_all(&self, name: &OsStr) -> io::Result<()> {
            fs::remove_dir_all(self.path.join(name))
        }

        pub fn remove_file_or_symlink(&self, name: &OsStr) -> io::Result<()> {
            let path = self.path.join(name);
            if fs::symlink_metadata(&path)?.file_attributes() & FILE_ATTRIBUTE_DIRECTORY.0 != 0 {
                fs::remove_dir(path)
            } else {
                fs::remove_file(path)
            }
        }

        pub fn set_symlink_permissions(
            &self,
            name: &OsStr,
            perm: fs::Permissions,
        ) -> io::Result<()> {
            fs::set_permissions(self.path.join(name), perm)
        }
    }
}
