//! One nonblocking, exclusive whole-file lock for a versioned append.
use std::fs::File;
use std::io;

#[cfg(not(windows))]
pub(super) fn try_lock(file: &File) -> io::Result<()> {
    file.try_lock().map_err(Into::into)
}

#[cfg(not(windows))]
pub(super) fn unlock(file: &File) -> io::Result<()> {
    file.unlock()
}

// We acquire one exclusive lock, never a second shared lock. Release that
// exact range once. A redundant unlock can report a lock violation on Wine
// even after a successful write. Do not suppress errors from the real unlock.
#[cfg(windows)]
pub(super) fn try_lock(file: &File) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::LockFile;

    // SAFETY: file owns a live handle for the duration of the synchronous call.
    // Cover the full range from offset zero, including future appends.
    if unsafe { LockFile(file.as_raw_handle(), 0, 0, u32::MAX, u32::MAX) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(windows)]
pub(super) fn unlock(file: &File) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::UnlockFile;

    // SAFETY: the owner keeps the same handle alive through this call.
    if unsafe { UnlockFile(file.as_raw_handle(), 0, 0, u32::MAX, u32::MAX) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
