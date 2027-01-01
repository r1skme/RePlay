//! The other end of `replay_core::ipc`: answers the window. Only programs of the same user get in.

use replay_core::ipc::{Answer, Command, pipe_name};
use replay_core::log;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::io::FromRawHandle;
use windows::Win32::Foundation::*;
use windows::Win32::Security::Authorization::{ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows::Win32::Security::*;
use windows::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAGS_AND_ATTRIBUTES, PIPE_ACCESS_DUPLEX};
use windows::Win32::System::Pipes::*;
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::core::{HSTRING, PWSTR, Result};

fn user() -> Result<String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let mut data = [0u64; 32];
        let mut size = 0;
        let got = GetTokenInformation(token, TokenUser, Some(data.as_mut_ptr() as _), size_of_val(&data) as u32, &mut size);
        let _ = CloseHandle(token);
        got?;
        let mut text = PWSTR::null();
        ConvertSidToStringSidW((*(data.as_ptr() as *const TOKEN_USER)).User.Sid, &mut text)?;
        let sid = text.to_string().unwrap_or_default();
        LocalFree(Some(HLOCAL(text.0 as _)));
        Ok(sid)
    }
}

pub struct Server {
    name: HSTRING,
    rights: PSECURITY_DESCRIPTOR,
    next: HANDLE,
}

unsafe impl Send for Server {}

impl Server {
    /// Fails when another recorder of this user already listens.
    pub fn new() -> Result<Self> {
        unsafe {
            let mut rights = PSECURITY_DESCRIPTOR::default();
            let text = format!("D:P(A;;GA;;;{})(A;;GA;;;SY)", user()?);
            ConvertStringSecurityDescriptorToSecurityDescriptorW(&HSTRING::from(text), SDDL_REVISION_1, &mut rights, None)?;
            let mut s = Server { name: HSTRING::from(pipe_name()), rights, next: HANDLE::default() };
            s.next = s.instance(true)?;
            Ok(s)
        }
    }

    unsafe fn instance(&self, first: bool) -> Result<HANDLE> {
        unsafe {
            let about =
                SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: self.rights.0, bInheritHandle: false.into() };
            let mut mode = PIPE_ACCESS_DUPLEX;
            if first {
                mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
            }
            let h = CreateNamedPipeW(
                &self.name,
                FILE_FLAGS_AND_ATTRIBUTES(mode.0),
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                4096,
                4096,
                0,
                Some(&about),
            );
            if h.is_invalid() { Err(windows::core::Error::from_thread()) } else { Ok(h) }
        }
    }

    /// Answers one after the other until the program ends. Questions are short, so nobody waits for long.
    pub fn run(mut self, answer: impl Fn(Command) -> Answer) {
        loop {
            let connected = unsafe { ConnectNamedPipe(self.next, None) };
            let ok = connected.map_or_else(|e| e.code() == ERROR_PIPE_CONNECTED.to_hresult(), |_| true);
            let mut pipe = unsafe { File::from_raw_handle(self.next.0) };
            // The next one can already connect while this one is answered.
            match unsafe { self.instance(false) } {
                Ok(h) => self.next = h,
                Err(e) => {
                    log!("Pipe: {}", e.message());
                    return;
                }
            }
            if !ok {
                continue;
            }
            let mut line = String::new();
            let read = BufReader::new((&pipe).take(1 << 16)).read_line(&mut line);
            if read.is_err() || line.is_empty() {
                continue;
            }
            let reply = match serde_json::from_str::<Command>(&line) {
                Ok(c) => answer(c),
                Err(e) => Answer::Failed { why: e.to_string() },
            };
            if let Ok(mut text) = serde_json::to_vec(&reply) {
                text.push(b'\n');
                let _ = pipe.write_all(&text);
                // Closing at once would throw away what the other side has not read.
                let _ = pipe.flush();
                let _ = unsafe { windows::Win32::Storage::FileSystem::FlushFileBuffers(HANDLE(std::os::windows::io::AsRawHandle::as_raw_handle(&pipe))) };
            }
        }
    }
}
