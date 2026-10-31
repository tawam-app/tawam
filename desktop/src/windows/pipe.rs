//! The pipe a mirror or camera session's video goes to the window through,
//! on Windows. Linux passes the window a pipe's file descriptor over D-Bus;
//! Windows' connection can't carry a handle, so `tawamd` makes a named pipe
//! with a random name only this user may open, and `StartMirror` returns the
//! name. The window opens it ([`open`]).
//!
//! It's a message pipe: each write (one frame) comes out of one read, so the
//! window's decoder gets whole frames and needn't wait for the next one to
//! see where a frame ends.

use std::io::{self, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use windows::Win32::Foundation::{ERROR_PIPE_CONNECTED, GENERIC_READ, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
    TokenUser,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_NONE, FILE_WRITE_ATTRIBUTES, OPEN_EXISTING,
    PIPE_ACCESS_OUTBOUND, WriteFile,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_MESSAGE, PIPE_REJECT_REMOTE_CLIENTS,
    PIPE_TYPE_MESSAGE, PIPE_WAIT, SetNamedPipeHandleState,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::core::{HSTRING, PWSTR};

/// How long the window has to open the pipe once it has its name.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// What the pipe holds before a write waits for the window to read.
const BUFFER: u32 = 1 << 20;

/// The pipe's end `tawamd` writes to. It waits for the window to open the
/// pipe on its first write.
pub struct Writer {
    pipe: Arc<OwnedHandle>,
    name: HSTRING,
    connected: bool,
}

/// Makes a pipe for one session; its name is for the window.
pub fn new() -> io::Result<(String, Writer)> {
    let mut random = [0u8; 16];
    getrandom::fill(&mut random).map_err(|e| io::Error::other(e.to_string()))?;
    let hex: String = random.iter().map(|b| format!("{b:02x}")).collect();
    let name = format!(r"\\.\pipe\tawam-media-{hex}");
    let wide = HSTRING::from(&name);
    let descriptor = only_this_user()?;
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0.0,
        bInheritHandle: false.into(),
    };
    let handle = unsafe {
        CreateNamedPipeW(
            &wide,
            PIPE_ACCESS_OUTBOUND,
            PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            BUFFER,
            0,
            0,
            Some(&attributes),
        )
    };
    if handle.is_invalid() {
        return Err(io::Error::last_os_error());
    }
    let pipe = Arc::new(unsafe { OwnedHandle::from_raw_handle(handle.0) });
    Ok((
        name,
        Writer {
            pipe,
            name: wide,
            connected: false,
        },
    ))
}

impl Writer {
    /// Waits for the window to open the pipe, for [`CONNECT_TIMEOUT`].
    fn connect(&mut self) -> io::Result<()> {
        let gave_up = Arc::new(AtomicBool::new(false));
        let done = Arc::new(AtomicBool::new(false));
        // Nothing ends a waiting ConnectNamedPipe but a client, so on time
        // out this opens the pipe itself.
        let watch = {
            let (gave_up, done, name) = (gave_up.clone(), done.clone(), self.name.clone());
            std::thread::spawn(move || {
                let deadline = std::time::Instant::now() + CONNECT_TIMEOUT;
                while !done.load(Ordering::SeqCst) {
                    let left = deadline.saturating_duration_since(std::time::Instant::now());
                    if left.is_zero() {
                        break;
                    }
                    std::thread::park_timeout(left);
                }
                if !done.load(Ordering::SeqCst) {
                    gave_up.store(true, Ordering::SeqCst);
                    let _ = open_handle(&name);
                }
            })
        };
        let result = unsafe { ConnectNamedPipe(handle(&self.pipe), None) };
        done.store(true, Ordering::SeqCst);
        watch.thread().unpark();
        let _ = watch.join();
        match result {
            Err(e) if e.code() != ERROR_PIPE_CONNECTED.to_hresult() => Err(e.into()),
            _ if gave_up.load(Ordering::SeqCst) => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the window didn't open the pipe",
            )),
            _ => {
                self.connected = true;
                Ok(())
            }
        }
    }
}

impl Write for Writer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if !self.connected {
            self.connect()?;
        }
        let mut written = 0;
        unsafe { WriteFile(handle(&self.pipe), Some(buf), Some(&mut written), None) }?;
        Ok(written as usize)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Opens pipe `name` (from `StartMirror` or `StartCamera`) for reading, a
/// frame per read.
pub fn open(name: &str) -> io::Result<OwnedHandle> {
    if !name.starts_with(r"\\.\pipe\tawam-media-") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a media pipe",
        ));
    }
    let pipe = open_handle(&HSTRING::from(name))?;
    let mode = PIPE_READMODE_MESSAGE;
    unsafe { SetNamedPipeHandleState(handle(&pipe), Some(&mode), None, None) }?;
    Ok(pipe)
}

fn open_handle(name: &HSTRING) -> io::Result<OwnedHandle> {
    let handle = unsafe {
        CreateFileW(
            name,
            // Setting the read mode takes write-attributes access.
            GENERIC_READ.0 | FILE_WRITE_ATTRIBUTES.0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
    }?;
    Ok(unsafe { OwnedHandle::from_raw_handle(handle.0) })
}

fn handle(owned: &OwnedHandle) -> HANDLE {
    HANDLE(owned.as_raw_handle())
}

/// A security descriptor (freed on drop) that lets only this process'
/// user in.
struct Descriptor(PSECURITY_DESCRIPTOR);

impl Drop for Descriptor {
    fn drop(&mut self) {
        unsafe { LocalFree(Some(HLOCAL(self.0.0))) };
    }
}

fn only_this_user() -> io::Result<Descriptor> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let token = OwnedHandle::from_raw_handle(token.0);
        let mut size = 0;
        let _ = GetTokenInformation(handle(&token), TokenUser, None, 0, &mut size);
        // u64s keep the SID's pointer aligned.
        let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
        GetTokenInformation(
            handle(&token),
            TokenUser,
            Some(buffer.as_mut_ptr().cast()),
            size,
            &mut size,
        )?;
        let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
        let mut sid = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut sid)?;
        let sddl = format!("D:P(A;;GA;;;{})", sid.to_string().unwrap_or_default());
        LocalFree(Some(HLOCAL(sid.0.cast())));
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            &HSTRING::from(sddl),
            SDDL_REVISION_1,
            &mut descriptor,
            None,
        )?;
        Ok(Descriptor(descriptor))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn frames_come_out_whole() {
        let (name, mut writer) = new().unwrap();
        let reader = std::thread::spawn(move || {
            let pipe = open(&name).unwrap();
            let mut file = std::fs::File::from(pipe);
            let mut sizes = Vec::new();
            let mut buf = vec![0u8; 1 << 16];
            while let Ok(n) = file.read(&mut buf) {
                if n == 0 {
                    break;
                }
                sizes.push(n);
            }
            sizes
        });
        writer.write_all(&[1; 10]).unwrap();
        writer.write_all(&[2; 3000]).unwrap();
        writer.write_all(&[3; 7]).unwrap();
        drop(writer);
        assert_eq!(reader.join().unwrap(), vec![10, 3000, 7]);
    }

    #[test]
    fn only_media_pipes_open() {
        assert!(open(r"\\.\pipe\other").is_err());
    }
}
