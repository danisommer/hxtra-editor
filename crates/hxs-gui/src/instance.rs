//! One editor window per Windows session: a named mutex, which the installer also checks.

/// Kept alive for as long as this process is the only editor.
pub struct Instance {
    #[cfg(windows)]
    _mutex: std::os::windows::io::OwnedHandle,
}

/// Claims the single instance, or brings the window titled `title` to the front and returns `None`.
#[cfg(windows)]
pub fn claim(title: &str) -> std::io::Result<Option<Instance>> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
    use windows_sys::Win32::System::Threading::CreateMutexW;

    let name = wide("Local\\HXtraEditor.Window");
    let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    let error = unsafe { GetLastError() };
    if handle.is_null() {
        return Err(std::io::Error::from_raw_os_error(error as i32));
    }
    let mutex = unsafe { OwnedHandle::from_raw_handle(handle) };
    match error {
        ERROR_ALREADY_EXISTS => {
            bring_to_front(title);
            Ok(None)
        }
        _ => Ok(Some(Instance { _mutex: mutex })),
    }
}

#[cfg(not(windows))]
pub fn claim(_title: &str) -> std::io::Result<Option<Instance>> {
    Ok(Some(Instance {}))
}

#[cfg(windows)]
fn bring_to_front(title: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, IsIconic, SW_RESTORE, SetForegroundWindow, ShowWindow};

    let class = wide("Window Class");
    let title = wide(title);
    let window = unsafe { FindWindowW(class.as_ptr(), title.as_ptr()) };
    if window.is_null() {
        return;
    }
    unsafe {
        if IsIconic(window) != 0 {
            ShowWindow(window, SW_RESTORE);
        }
        SetForegroundWindow(window);
    }
}

#[cfg(windows)]
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}
