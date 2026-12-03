//! Hand off the first unhandled Windows exception to the prestarted launcher helper.
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::ptr::{null, null_mut};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use windows_sys::Win32::Foundation::WAIT_TIMEOUT;
use windows_sys::Win32::Storage::FileSystem::WriteFile;
use windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS;
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, GetCurrentThreadId, TerminateProcess, WaitForSingleObject,
};

struct Watcher {
    child: Child,
    pipe: OwnedHandle,
    requested: AtomicBool,
}

static WATCHER: OnceLock<Option<Watcher>> = OnceLock::new();
const WAIT_MS: u32 = 8_000;

fn start() -> std::io::Result<Watcher> {
    let exe = std::env::current_exe()?;
    let port = exe
        .ancestors()
        .nth(3)
        .ok_or_else(|| std::io::Error::other("unpacked port not found"))?;
    let mut read = null_mut();
    let mut write = null_mut();
    // SAFETY: writable out-pointers. The endpoints do not inherit by default.
    if unsafe { CreatePipe(&mut read, &mut write, null(), 4096) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: take sole ownership of the two handles just returned by CreatePipe.
    let (read, pipe) = unsafe {
        (
            OwnedHandle::from_raw_handle(read),
            OwnedHandle::from_raw_handle(write),
        )
    };
    let child = Command::new(port.join("not-aim-xbox-port.exe"))
        .arg("--crash-writer")
        .stdin(Stdio::from(read))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()?;
    Ok(Watcher {
        child,
        pipe,
        requested: AtomicBool::new(false),
    })
}

pub(super) fn prepare() {
    WATCHER.get_or_init(|| {
        let dir = std::path::PathBuf::from(std::env::var_os("VICTORY_MINIDUMP_DIR")?);
        if !dir.is_absolute() || !dir.is_dir() {
            tracing::warn!("crash mini dump disabled: invalid session directory");
            return None;
        }
        start()
            .map_err(|e| tracing::warn!("could not start crash mini dump helper: {e}"))
            .ok()
    });
}

#[repr(C)]
struct Request {
    magic: u32,
    thread: u32,
    exception: u64,
}
const _: () = assert!(size_of::<Request>() == 16);

pub(super) fn request(info: *const EXCEPTION_POINTERS) {
    let Some(Some(watcher)) = WATCHER.get() else {
        return;
    };
    if info.is_null() {
        return;
    }
    let child = watcher.child.as_raw_handle();
    // SAFETY: the fixed-size packet fits the empty synchronous pipe's buffer. Only the
    // first request writes. EXCEPTION_POINTERS stays in the blocked faulting thread
    // and is consumed by MiniDumpWriteDump with ClientPointers=TRUE in the helper.
    unsafe {
        if !watcher.requested.swap(true, Ordering::AcqRel) {
            let packet = Request {
                magic: 0x3250_4D44,
                thread: GetCurrentThreadId(),
                exception: info as u64,
            };
            let mut written = 0;
            if WriteFile(
                watcher.pipe.as_raw_handle(),
                (&raw const packet).cast(),
                size_of::<Request>() as u32,
                &mut written,
                null_mut(),
            ) == 0
                || written != size_of::<Request>() as u32
            {
                return;
            }
        }
        // A simultaneous second fault must not terminate the game during the first dump.
        if WaitForSingleObject(child, WAIT_MS) == WAIT_TIMEOUT {
            TerminateProcess(child, 9);
        }
    }
}
