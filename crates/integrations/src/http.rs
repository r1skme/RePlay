//! Questions to web servers, with the HTTP client of Windows. And a tiny server for programs on this PC.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;
use windows::Win32::Foundation::{GetLastError, WIN32_ERROR};
use windows::Win32::Networking::WinHttp::*;
use windows::core::{HSTRING, PCWSTR, w};

struct Handle(*mut core::ffi::c_void);

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            let _ = unsafe { WinHttpCloseHandle(self.0) };
        }
    }
}

fn check(h: *mut core::ffi::c_void) -> io::Result<Handle> {
    if h.is_null() { Err(last()) } else { Ok(Handle(h)) }
}

fn last() -> io::Error {
    from_code(unsafe { GetLastError() })
}

fn from_code(e: WIN32_ERROR) -> io::Error {
    let text = match e.0 {
        12002 => replay_core::tr("Сервер не ответил вовремя", "The server took too long"),
        12007 => replay_core::tr("Сервер не найден. Проверьте интернет", "The server was not found. Check your connection"),
        12029 => replay_core::tr("Нет соединения с сервером", "No connection to the server"),
        12175 => replay_core::tr("Защищённое соединение не установлено", "No secure connection"),
        _ => return io::Error::from_raw_os_error(e.0 as i32),
    };
    io::Error::other(text)
}

fn from_windows(e: windows::core::Error) -> io::Error {
    from_code(WIN32_ERROR(e.code().0 as u32 & 0xFFFF))
}

pub struct Request<'a> {
    pub method: &'a str,
    pub host: &'a str,
    pub port: u16,
    pub path: &'a str,
    pub headers: &'a str,
    /// Accepts the certificate that a game made for itself. Only ever used for this PC.
    pub own_certificate: bool,
    pub seconds: u32,
}

/// Sends `size` bytes from `body`, returns the status and the answer.
pub fn ask(r: &Request, body: &mut dyn Read, size: u64, mut progress: impl FnMut(u64) -> bool) -> io::Result<(u32, Vec<u8>)> {
    unsafe {
        let session = check(WinHttpOpen(w!("RePlay"), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0))?;
        let ms = r.seconds as i32 * 1000;
        WinHttpSetTimeouts(session.0, ms, ms, ms, ms).map_err(from_windows)?;
        let connection = check(WinHttpConnect(session.0, &HSTRING::from(r.host), r.port, 0))?;
        let request = check(WinHttpOpenRequest(
            connection.0,
            &HSTRING::from(r.method),
            &HSTRING::from(r.path),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        if r.own_certificate && r.host == "127.0.0.1" {
            let ignore = SECURITY_FLAG_IGNORE_UNKNOWN_CA | SECURITY_FLAG_IGNORE_CERT_CN_INVALID | SECURITY_FLAG_IGNORE_CERT_DATE_INVALID;
            WinHttpSetOption(Some(request.0), WINHTTP_OPTION_SECURITY_FLAGS, Some(&ignore.to_le_bytes())).map_err(from_windows)?;
        }
        let mut headers = r.headers.to_string();
        if size > u32::MAX as u64 {
            headers.push_str(&format!("Content-Length: {size}\r\n"));
        }
        let headers: Vec<u16> = headers.encode_utf16().collect();
        let total = if size > u32::MAX as u64 { 0 } else { size as u32 };
        WinHttpSendRequest(request.0, if headers.is_empty() { None } else { Some(&headers) }, None, 0, total, 0).map_err(from_windows)?;
        let (mut buffer, mut sent) = (vec![0u8; 1 << 16], 0u64);
        while sent < size {
            let n = body.read(&mut buffer)?;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            let mut written = 0;
            WinHttpWriteData(request.0, Some(buffer.as_ptr() as _), n as u32, &mut written).map_err(from_windows)?;
            sent += n as u64;
            if !progress(sent) {
                return Err(io::ErrorKind::Interrupted.into());
            }
        }
        WinHttpReceiveResponse(request.0, std::ptr::null_mut()).map_err(from_windows)?;
        let (mut status, mut length) = (0u32, 4u32);
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as _),
            &mut length,
            std::ptr::null_mut(),
        )
        .map_err(from_windows)?;
        let mut answer = Vec::new();
        loop {
            let mut n = 0;
            WinHttpReadData(request.0, buffer.as_mut_ptr() as _, buffer.len() as u32, &mut n).map_err(from_windows)?;
            if n == 0 {
                return Ok((status, answer));
            }
            answer.extend_from_slice(&buffer[..n as usize]);
            if answer.len() > 64 << 20 {
                return Err(io::ErrorKind::FileTooLarge.into());
            }
        }
    }
}

/// A question that reached our server.
#[derive(Debug, Default)]
pub struct Call {
    pub method: String,
    pub path: String,
    pub query: Vec<(String, String)>,
    /// From the `Authorization` header.
    pub token: String,
    /// The page of a browser that sent this, if any.
    pub origin: String,
    pub host: String,
    pub body: Vec<u8>,
}

impl Call {
    pub fn get(&self, key: &str) -> Option<&str> {
        self.query.iter().find(|q| q.0 == key).map(|q| q.1.as_str())
    }
}

pub type Answerer = Arc<dyn Fn(Call) -> (u16, String) + Send + Sync>;

/// Listens on this PC only. Nobody from the network can reach it.
pub struct Server {
    pub port: u16,
    stop: Arc<AtomicBool>,
}

impl Server {
    pub fn start(port: u16, answer: Answerer) -> io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", port))?;
        let port = listener.local_addr()?.port();
        let stop = Arc::new(AtomicBool::new(false));
        let (s, open) = (stop.clone(), Arc::new(AtomicU32::new(0)));
        std::thread::Builder::new().name("local server".into()).stack_size(1 << 17).spawn(move || {
            for c in listener.incoming() {
                if s.load(Ordering::Relaxed) {
                    return;
                }
                let Ok(c) = c else { continue };
                if open.fetch_add(1, Ordering::Relaxed) >= 16 {
                    open.fetch_sub(1, Ordering::Relaxed);
                    continue;
                }
                let (answer, s, n) = (answer.clone(), s.clone(), open.clone());
                let talking = std::thread::Builder::new().name("local client".into()).stack_size(1 << 18).spawn(move || {
                    let _ = talk(c, &answer, &s);
                    n.fetch_sub(1, Ordering::Relaxed);
                });
                if talking.is_err() {
                    open.fetch_sub(1, Ordering::Relaxed);
                }
            }
        })?;
        Ok(Server { port, stop })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Wakes up the thread that waits for somebody.
        let _ = TcpStream::connect_timeout(&([127, 0, 0, 1], self.port).into(), Duration::from_millis(200));
    }
}

/// A game keeps its connection and sends one thing after the other.
fn talk(c: TcpStream, answer: &Answerer, stop: &AtomicBool) -> io::Result<()> {
    c.set_read_timeout(Some(Duration::from_secs(60)))?;
    c.set_write_timeout(Some(Duration::from_secs(5)))?;
    c.set_nodelay(true)?;
    let mut read = BufReader::new(c.try_clone()?);
    let mut write = c;
    while !stop.load(Ordering::Relaxed) {
        let Some((call, keep)) = receive(&mut read, &mut write)? else { return Ok(()) };
        let (status, text) = answer(call);
        let word = match status {
            200 => "OK",
            400 => "Bad Request",
            401 => "Unauthorized",
            403 => "Forbidden",
            404 => "Not Found",
            _ => "Error",
        };
        let end = if keep { "keep-alive" } else { "close" };
        write.write_all(
            format!(
                "HTTP/1.1 {status} {word}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: {end}\r\n\r\n{text}",
                text.len()
            )
            .as_bytes(),
        )?;
        if !keep {
            return Ok(());
        }
    }
    Ok(())
}

fn receive(read: &mut BufReader<TcpStream>, write: &mut TcpStream) -> io::Result<Option<(Call, bool)>> {
    let bad = || io::Error::from(io::ErrorKind::InvalidData);
    let line = |read: &mut BufReader<TcpStream>| -> io::Result<String> {
        let mut text = Vec::new();
        read.take(8192).read_until(b'\n', &mut text)?;
        String::from_utf8(text).map(|t| t.trim_end().to_string()).map_err(|_| bad())
    };
    let first = line(read)?;
    if first.is_empty() {
        return Ok(None);
    }
    let mut words = first.split(' ');
    let (method, target, version) = (words.next().ok_or(bad())?, words.next().ok_or(bad())?, words.next().unwrap_or(""));
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut call = Call { method: method.into(), path: decode(path), ..Default::default() };
    call.query = query.split('&').filter(|q| !q.is_empty()).map(|q| q.split_once('=').unwrap_or((q, ""))).map(|(k, v)| (decode(k), decode(v))).collect();
    let (mut length, mut keep) = (0usize, version == "HTTP/1.1");
    for n in 0.. {
        let h = line(read)?;
        if h.is_empty() {
            break;
        }
        if n > 60 {
            return Err(bad());
        }
        let Some((key, value)) = h.split_once(':') else { continue };
        let value = value.trim();
        match key.to_ascii_lowercase().as_str() {
            "content-length" => length = value.parse().map_err(|_| bad())?,
            "connection" => keep = !value.eq_ignore_ascii_case("close"),
            "authorization" => call.token = value.strip_prefix("Bearer ").unwrap_or(value).into(),
            "origin" => call.origin = value.into(),
            "host" => call.host = value.into(),
            "expect" => write.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?,
            _ => {}
        }
    }
    if length > 4 << 20 {
        return Err(bad());
    }
    call.body = vec![0; length];
    read.read_exact(&mut call.body)?;
    Ok(Some((call, keep)))
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut n = 0;
    while n < bytes.len() {
        let hex = (bytes[n] == b'%').then(|| text.get(n + 1..n + 3).and_then(|h| u8::from_str_radix(h, 16).ok())).flatten();
        match hex {
            Some(b) => {
                out.push(b);
                n += 3;
            }
            None => {
                out.push(if bytes[n] == b'+' { b' ' } else { bytes[n] });
                n += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_addresses() {
        assert_eq!(decode("%D0%AD%D0%B9%D1%81+1%"), "Эйс 1%");
        assert_eq!(decode("a%2"), "a%2");
        assert_eq!(decode("%я"), "%я");
    }

    #[test]
    fn several_questions_over_one_connection() {
        let s = Server::start(0, Arc::new(|c| (200, format!("{} {} {}", c.method, c.path, c.body.len())))).unwrap();
        let mut c = TcpStream::connect(("127.0.0.1", s.port)).unwrap();
        for n in [3usize, 0, 5] {
            c.write_all(format!("POST /x HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {n}\r\n\r\n").as_bytes()).unwrap();
            c.write_all(&vec![b'a'; n]).unwrap();
            let mut buffer = [0u8; 1024];
            let got = c.read(&mut buffer).unwrap();
            let text = String::from_utf8_lossy(&buffer[..got]).into_owned();
            assert!(text.starts_with("HTTP/1.1 200") && text.ends_with(&format!("POST /x {n}")), "{text}");
        }
    }
}
