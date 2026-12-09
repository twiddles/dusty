use std::{
    io,
    mem::size_of,
    path::{Component, Path, Prefix},
};
use windows::Win32::{System::Com::*, UI::Shell::*};
use windows::core::HSTRING;

pub(super) fn recycle(path: &Path) -> io::Result<()> {
    // The shell interprets ordinary DOS paths. A verbatim path which cannot
    // be represented exactly (e.g. a trailing dot) must not go to the shell.
    let path = dunce::simplified(path);
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return Err(io::Error::other("expected an absolute path"));
    };
    let Prefix::Disk(letter) = prefix.kind() else {
        return Err(io::Error::other(
            "path cannot be recycled safely on this volume — use D to delete permanently",
        ));
    };
    let volume = HSTRING::from(format!("{}:\\", letter as char));
    let mut info = SHQUERYRBINFO {
        cbSize: size_of::<SHQUERYRBINFO>() as u32,
        ..Default::default()
    };
    let name = HSTRING::from(path.as_os_str());

    // This operation runs on a dedicated worker thread. All COM interfaces
    // are dropped before balancing CoInitializeEx with CoUninitialize.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let result = (|| -> io::Result<()> {
            SHQueryRecycleBinW(&volume, &mut info).map_err(|_| {
                io::Error::other("this volume has no Recycle Bin — use D to delete permanently")
            })?;
            let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
            op.SetOperationFlags(
                FOF_NO_UI | FOF_NO_CONNECTED_ELEMENTS | FOFX_RECYCLEONDELETE | FOFX_EARLYFAILURE,
            )?;
            let item: IShellItem = SHCreateItemFromParsingName(&name, None)?;
            op.DeleteItem(&item, None)?;
            op.PerformOperations()?;
            if op.GetAnyOperationsAborted()?.as_bool() {
                return Err(io::Error::other("Recycle Bin operation was aborted"));
            }
            Ok(())
        })();
        CoUninitialize();
        result
    }
}
