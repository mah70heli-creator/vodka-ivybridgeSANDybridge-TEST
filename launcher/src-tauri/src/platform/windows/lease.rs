use std::{
    fs::{File, OpenOptions},
    io,
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    process::{Child, ChildStdin, Command},
};
use windows::Win32::{
    Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_SHARING_VIOLATION, HANDLE},
    System::Threading::GetCurrentProcess,
};

// LockFileEx byte locks belong to the parent process. A deny-share open,
// in contrast, remains exclusive until the last handle to that open closes.
pub(crate) fn configure(options: &mut OpenOptions) {
    options.share_mode(0);
}

pub(crate) fn busy(error: &io::Error) -> bool {
    error.raw_os_error() == Some(ERROR_SHARING_VIOLATION.0 as i32)
}

fn inheritable(file: &File) -> io::Result<OwnedHandle> {
    let mut duplicate = HANDLE::default();
    // SAFETY: the source is borrowed for the entire call. DuplicateHandle
    // creates a distinct handle owned exclusively by the returned value.
    unsafe {
        let current = GetCurrentProcess();
        DuplicateHandle(
            current,
            HANDLE(file.as_raw_handle()),
            current,
            &mut duplicate,
            0,
            true,
            DUPLICATE_SAME_ACCESS,
        )?;
        Ok(OwnedHandle::from_raw_handle(duplicate.0))
    }
}

pub(crate) fn spawn<'a>(
    mut command: Command,
    files: impl Iterator<Item = &'a File>,
) -> io::Result<(Child, Option<ChildStdin>)> {
    // Only the duplicate handles are inheritable, and only across spawn.
    // The runner redirects all three standard streams, enabling inheritance.
    let _handles = files.map(inheritable).collect::<io::Result<Vec<_>>>()?;
    Ok((command.spawn()?, None))
}
