use std::path::Path;

#[cfg(not(windows))]
pub fn recycle_file(_: &Path) -> Result<(), String> {
    Err("Recycle Bin integration is unavailable on this platform.".into())
}

#[cfg(windows)]
pub fn recycle_file(path: &Path) -> Result<(), String> {
    use std::{mem::size_of, os::windows::ffi::OsStrExt};
    use windows::{
        Win32::{
            System::Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize,
            },
            UI::Shell::{
                FOF_NOERRORUI, FOF_SILENT, FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE, FileOperation,
                IFileOperation, IShellItem, SHCreateItemFromParsingName, SHQUERYRBINFO,
                SHQueryRecycleBinW,
            },
        },
        core::PCWSTR,
    };
    let unavailable = || "Windows could not move this file to the Recycle Bin.".to_owned();
    let explicit_drive_path = |path: &Path| -> Result<Vec<u16>, String> {
        let wide: Vec<_> = path.as_os_str().encode_wide().collect();
        let prefix: Vec<_> = r"\\?\".encode_utf16().collect();
        let wide = wide.strip_prefix(prefix.as_slice()).unwrap_or(&wide);
        let [drive, 58, 92, ..] = wide else {
            return Err(unavailable());
        };
        if !u8::try_from(*drive).is_ok_and(|value| value.is_ascii_alphabetic()) || wide.contains(&0)
        {
            return Err(unavailable());
        }
        Ok(wide.iter().copied().chain([0]).collect())
    };
    let root = path.ancestors().last().ok_or_else(unavailable)?;
    let root = explicit_drive_path(root)?;
    let name = explicit_drive_path(path)?;
    let mut info = SHQUERYRBINFO {
        cbSize: size_of::<SHQUERYRBINFO>() as u32,
        ..Default::default()
    };
    // COM objects are scoped to the background thread that executes this action.
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok() }.map_err(|_| unavailable())?;
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }
    let _apartment = Apartment;
    let result = unsafe {
        SHQueryRecycleBinW(PCWSTR(root.as_ptr()), &mut info).and_then(|()| {
            let operation: IFileOperation =
                CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
            operation.SetOperationFlags(
                FOFX_RECYCLEONDELETE | FOFX_EARLYFAILURE | FOF_NOERRORUI | FOF_SILENT,
            )?;
            let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(name.as_ptr()), None)?;
            operation.DeleteItem(&item, None)?;
            operation.PerformOperations()?;
            operation.GetAnyOperationsAborted()
        })
    };
    if result.is_ok_and(|aborted| !aborted.as_bool())
        && path
            .symlink_metadata()
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    {
        Ok(())
    } else {
        Err(unavailable())
    }
}
