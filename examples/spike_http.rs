use std::{
    ffi::c_void,
    io::{BufRead, BufReader, Read, Write},
    net::{IpAddr, SocketAddr, TcpListener, TcpStream},
    ptr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, Mutex,
    },
    time::{Duration, Instant},
};
use taskbar_radio_atlas_bsk::netguard::{check_host, is_public};
use windows::{
    core::{w, PCWSTR},
    Win32::Networking::WinHttp::*,
};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
struct Handle(*mut c_void);
impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}
struct Callback {
    closed: AtomicBool,
    bypass: bool,
    ip: Mutex<Option<String>>,
    done: Mutex<bool>,
    wake: Condvar,
}
struct Request {
    handle: *mut c_void,
    state: Arc<Callback>,
}
impl Drop for Request {
    fn drop(&mut self) {
        if !self.state.closed.swap(true, Ordering::SeqCst) {
            unsafe {
                let _ = WinHttpCloseHandle(self.handle);
            }
        }
        let mut done = self.state.done.lock().unwrap();
        while !*done {
            done = self.state.wake.wait(done).unwrap();
        }
    }
}
unsafe extern "system" fn callback(h: *mut c_void, ctx: usize, status: u32, info: *mut c_void, _: u32) {
    if ctx == 0 {
        return;
    }
    let state = &*(ctx as *const Callback);
    if status == WINHTTP_CALLBACK_STATUS_HANDLE_CLOSING {
        *state.done.lock().unwrap() = true;
        state.wake.notify_all();
        return;
    }
    if info.is_null() {
        return;
    }
    let p = info as *const u16;
    let mut len = 0;
    while len < 100 && *p.add(len) != 0 {
        len += 1;
    }
    let text = String::from_utf16_lossy(std::slice::from_raw_parts(p, len));
    let addr = text.trim_matches(['[', ']']).split('%').next().unwrap_or("");
    let allowed = state.bypass
        || addr
            .parse::<IpAddr>()
            .map(|ip| is_public(ip, false) && check_host(&ip.to_string(), 0, false).is_ok())
            .unwrap_or(false);
    *state.ip.lock().unwrap() = Some(text.clone());
    println!("callback status={status} ip={text} allowed={allowed}");
    if !allowed && !state.closed.swap(true, Ordering::SeqCst) {
        let _ = WinHttpCloseHandle(h);
    }
}
struct Url {
    host: String,
    port: u16,
    path: String,
    secure: bool,
    origin: String,
}
fn parse_url(url: &str) -> Result<Url, String> {
    let encoded: Vec<u16> = url.encode_utf16().collect();
    let mut c = URL_COMPONENTS {
        dwStructSize: std::mem::size_of::<URL_COMPONENTS>() as u32,
        dwSchemeLength: 1,
        dwHostNameLength: 1,
        dwUserNameLength: 1,
        dwPasswordLength: 1,
        dwUrlPathLength: 1,
        dwExtraInfoLength: 1,
        ..Default::default()
    };
    unsafe {
        WinHttpCrackUrl(&encoded, 0, &mut c).map_err(|e| format!("CrackUrl: {e:?}"))?;
    }
    unsafe fn part(p: windows::core::PWSTR, n: u32) -> String {
        if n == 0 {
            String::new()
        } else {
            String::from_utf16_lossy(std::slice::from_raw_parts(p.0, n as usize))
        }
    }
    let scheme = unsafe { part(c.lpszScheme, c.dwSchemeLength) }.to_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err("scheme not HTTP(S)".into());
    }
    if c.dwUserNameLength != 0 || c.dwPasswordLength != 0 {
        return Err("userinfo forbidden".into());
    }
    let host = unsafe { part(c.lpszHostName, c.dwHostNameLength) };
    let host = host.trim_matches(['[', ']']).to_string();
    let path = unsafe { part(c.lpszUrlPath, c.dwUrlPathLength) };
    let extra = unsafe { part(c.lpszExtraInfo, c.dwExtraInfoLength) };
    let origin =
        format!("{}://{}:{}", scheme, if host.contains(':') { format!("[{host}]") } else { host.clone() }, c.nPort);
    Ok(Url {
        host,
        port: c.nPort,
        path: format!("{}{}", if path.is_empty() { "/" } else { &path }, extra.split('#').next().unwrap_or("")),
        secure: scheme == "https",
        origin,
    })
}
fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}
fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let mut url = None;
    let mut max = 4 * 1024 * 1024usize;
    let mut no_precheck = false;
    let mut icy = false;
    let mut redirect_test = false;
    let mut raw = false;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--max-bytes" => max = args.next().ok_or("missing max bytes")?.parse().map_err(|_| "invalid max bytes")?,
            "--no-precheck" => no_precheck = true,
            "--icy-selftest" => icy = true,
            "--redirect-selftest" => redirect_test = true,
            "--raw" => raw = true,
            _ if url.is_none() => url = Some(a),
            _ => return Err("unexpected argument".into()),
        }
    }
    if icy || redirect_test {
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        url = Some(format!("http://127.0.0.1:{}/", listener.local_addr().unwrap().port()));
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = listener.accept() {
                let mut request = Vec::new();
                let mut byte = [0u8; 1];
                while request.len() < 65536 && s.read_exact(&mut byte).is_ok() {
                    request.push(byte[0]);
                    if request.ends_with(b"\r\n\r\n") {
                        break;
                    }
                }
                let response: &[u8] = if redirect_test {
                    b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/\r\nContent-Length: 0\r\n\r\n"
                } else {
                    b"ICY 200 OK\r\nicy-metaint: 16000\r\n\r\nhello"
                };
                let _ = s.write_all(response);
                let _ = s.shutdown(std::net::Shutdown::Write);
            }
        });
    }
    let mut url = url.ok_or("missing URL")?;
    let start = Instant::now();
    for hop in 0..=3 {
        if start.elapsed() >= Duration::from_secs(12) {
            return Err("total timeout".into());
        }
        let u = parse_url(&url)?;
        let bypass = (icy || redirect_test) && hop == 0;
        let outcome = if raw {
            let ips = if bypass {
                vec![SocketAddr::new("127.0.0.1".parse().unwrap(), u.port)]
            } else {
                check_host(&u.host, u.port, false).map_err(|e| e.to_string())?
            };
            println!("precheck: {ips:?}");
            raw_request(&u, &ips, max, start)?
        } else {
            if !no_precheck && !bypass {
                println!("precheck: {:?}", check_host(&u.host, u.port, false).map_err(|e| e.to_string())?);
            }
            unsafe { request(&u, max, bypass, start)? }
        };
        println!(
            "hop={} status={} ip={} bytes={} elapsed_ms={}",
            hop + 1,
            outcome.0,
            outcome.1,
            outcome.2,
            start.elapsed().as_millis()
        );
        if let Some(location) = outcome.3 {
            if hop == 3 {
                return Err("too many redirects".into());
            }
            url = if location.starts_with("http://") || location.starts_with("https://") {
                location
            } else if location.starts_with("//") {
                format!("{}:{}", if u.secure { "https" } else { "http" }, location)
            } else if location.starts_with('/') {
                format!("{}{}", u.origin, location)
            } else if location.starts_with('?') {
                format!("{}{}{}", u.origin, u.path.split('?').next().unwrap_or("/"), location)
            } else {
                let path = u.path.split('?').next().unwrap_or("/");
                let directory = path.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("");
                format!("{}{}/{}", u.origin, directory, location)
            };
        } else {
            return Ok(());
        }
    }
    unreachable!()
}
unsafe fn request(
    u: &Url,
    max: usize,
    bypass: bool,
    start: Instant,
) -> Result<(u32, String, usize, Option<String>), String> {
    let session =
        Handle(WinHttpOpen(w!("radio-atlas-spike"), WINHTTP_ACCESS_TYPE_NO_PROXY, PCWSTR::null(), PCWSTR::null(), 0));
    if session.0.is_null() {
        return Err(format!("WinHttpOpen: {:?}", windows::core::Error::from_win32()));
    }
    WinHttpSetTimeouts(session.0, 4000, 4000, 12000, 12000).map_err(|e| format!("timeouts: {e:?}"))?;
    let host = wide(&u.host);
    let conn = Handle(WinHttpConnect(session.0, PCWSTR(host.as_ptr()), u.port, 0));
    if conn.0.is_null() {
        return Err(format!("WinHttpConnect: {:?}", windows::core::Error::from_win32()));
    }
    let path = wide(&u.path);
    let req_handle = Handle(WinHttpOpenRequest(
        conn.0,
        w!("GET"),
        PCWSTR(path.as_ptr()),
        PCWSTR::null(),
        PCWSTR::null(),
        ptr::null(),
        if u.secure { WINHTTP_FLAG_SECURE } else { WINHTTP_OPEN_REQUEST_FLAGS(0) },
    ));
    if req_handle.0.is_null() {
        return Err(format!("WinHttpOpenRequest: {:?}", windows::core::Error::from_win32()));
    }
    WinHttpSetOption(
        Some(req_handle.0),
        WINHTTP_OPTION_REDIRECT_POLICY,
        Some(&WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_ne_bytes()),
    )
    .map_err(|e| format!("redirect policy: {e:?}"))?;
    let state = Arc::new(Callback {
        closed: AtomicBool::new(false),
        bypass,
        ip: Mutex::new(None),
        done: Mutex::new(false),
        wake: Condvar::new(),
    });
    let context = Arc::as_ptr(&state) as usize;
    WinHttpSetOption(Some(req_handle.0), WINHTTP_OPTION_CONTEXT_VALUE, Some(&context.to_ne_bytes()))
        .map_err(|e| format!("context: {e:?}"))?;
    let previous = WinHttpSetStatusCallback(
        req_handle.0,
        Some(callback),
        WINHTTP_CALLBACK_STATUS_CONNECTING_TO_SERVER
            | WINHTTP_CALLBACK_STATUS_CONNECTED_TO_SERVER
            | WINHTTP_CALLBACK_STATUS_HANDLE_CLOSING,
        0,
    );
    if previous.map(|f| f as usize) == Some(usize::MAX) {
        return Err("WinHttpSetStatusCallback failed".into());
    }
    let req = Request { handle: req_handle.0, state: state.clone() };
    std::mem::forget(req_handle);
    let result = WinHttpSendRequest(req.handle, None, None, 0, 0, context);
    if state.closed.load(Ordering::SeqCst) {
        return Err("callback rejected actual destination".into());
    }
    result.map_err(|e| format!("WinHttpSendRequest: {e:?}"))?;
    WinHttpReceiveResponse(req.handle, ptr::null_mut()).map_err(|e| format!("WinHttpReceiveResponse: {e:?}"))?;
    let mut status = 0u32;
    let mut size = 4;
    let mut index = 0;
    WinHttpQueryHeaders(
        req.handle,
        WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
        PCWSTR::null(),
        Some((&mut status as *mut u32).cast()),
        &mut size,
        &mut index,
    )
    .map_err(|e| format!("status: {e:?}"))?;
    let location = if (300..400).contains(&status) {
        let mut buf = vec![0u16; 8192];
        let mut size = (buf.len() * 2) as u32;
        let mut index = 0;
        WinHttpQueryHeaders(
            req.handle,
            WINHTTP_QUERY_LOCATION,
            PCWSTR::null(),
            Some(buf.as_mut_ptr().cast()),
            &mut size,
            &mut index,
        )
        .map_err(|e| format!("location: {e:?}"))?;
        Some(String::from_utf16_lossy(&buf[..size as usize / 2]).trim_end_matches('\0').to_string())
    } else {
        None
    };
    let mut count = 0;
    let mut buf = [0u8; 8192];
    if location.is_none() {
        loop {
            if start.elapsed() >= Duration::from_secs(12) {
                return Err("total timeout".into());
            }
            let remain = 12000i32.saturating_sub(start.elapsed().as_millis() as i32).max(1);
            WinHttpSetTimeouts(req.handle, remain.min(4000), remain.min(4000), remain, remain)
                .map_err(|e| format!("timeouts: {e:?}"))?;
            let mut n = 0;
            WinHttpReadData(
                req.handle,
                buf.as_mut_ptr().cast(),
                ((max - count).saturating_add(1)).min(buf.len()) as u32,
                &mut n,
            )
            .map_err(|e| format!("read: {e:?}"))?;
            if n == 0 {
                break;
            }
            count += n as usize;
            if count > max {
                return Err("body exceeds limit".into());
            }
        }
    }
    let ip = state.ip.lock().unwrap().clone().unwrap_or_else(|| "callback missing".into());
    Ok((status, ip, count, location))
}

trait NetworkStream: Read + Write {}
impl<T: Read + Write> NetworkStream for T {}

#[derive(Debug)]
struct DeadlineStream {
    socket: TcpStream,
    start: Instant,
}
impl DeadlineStream {
    fn remaining(&self) -> std::io::Result<Duration> {
        Duration::from_secs(12)
            .checked_sub(self.start.elapsed())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::TimedOut, "total timeout"))
    }
}
impl Read for DeadlineStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.socket.set_read_timeout(Some(self.remaining()?))?;
        self.socket.read(buf)
    }
}
impl Write for DeadlineStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.socket.set_write_timeout(Some(self.remaining()?))?;
        self.socket.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.socket.flush()
    }
}

fn bounded_line(reader: &mut impl BufRead, remaining: &mut usize) -> Result<String, String> {
    let mut bytes = Vec::new();
    let count =
        reader.take((*remaining as u64).saturating_add(1)).read_until(b'\n', &mut bytes).map_err(|e| e.to_string())?;
    if count > *remaining {
        return Err("headers exceed 64 KiB".into());
    }
    *remaining -= count;
    if !bytes.ends_with(b"\r\n") {
        return Err("invalid HTTP line".into());
    }
    bytes.truncate(bytes.len() - 2);
    String::from_utf8(bytes).map_err(|_| "invalid HTTP header encoding".into())
}

fn raw_request(
    u: &Url,
    addresses: &[SocketAddr],
    max: usize,
    start: Instant,
) -> Result<(u32, String, usize, Option<String>), String> {
    let mut socket = None;
    let mut last_error = String::new();
    for address in addresses {
        let remaining = Duration::from_secs(12).checked_sub(start.elapsed()).ok_or("total timeout")?;
        match TcpStream::connect_timeout(address, remaining.min(Duration::from_secs(4))) {
            Ok(s) => {
                socket = Some((s, address.ip()));
                break;
            }
            Err(e) => last_error = e.to_string(),
        }
    }
    let (socket, ip) = socket.ok_or_else(|| format!("connect: {last_error}"))?;
    let socket = DeadlineStream { socket, start };
    let mut stream: Box<dyn NetworkStream> = if u.secure {
        let connector = native_tls::TlsConnector::new().map_err(|e| format!("TLS setup: {e}"))?;
        Box::new(connector.connect(&u.host, socket).map_err(|e| format!("TLS handshake: {e}"))?)
    } else {
        Box::new(socket)
    };
    let authority = u.origin.split_once("://").unwrap().1;
    if u.path.bytes().any(|b| b <= b' ' || b == 127) || authority.bytes().any(|b| b <= b' ' || b == 127) {
        return Err("invalid HTTP request target".into());
    }
    write!(
        stream,
        "GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: radio-atlas-spike\r\nIcy-MetaData: 1\r\nConnection: close\r\n\r\n",
        u.path, authority
    )
    .map_err(|e| e.to_string())?;
    let mut reader = BufReader::new(stream);
    let mut remaining = 65536;
    let status_line = bounded_line(&mut reader, &mut remaining)?;
    let mut fields = status_line.split_whitespace();
    match fields.next() {
        Some("HTTP/1.0" | "HTTP/1.1" | "ICY") => (),
        _ => return Err(format!("unsupported status line: {status_line}")),
    }
    let status: u32 = fields.next().ok_or("missing status")?.parse().map_err(|_| "invalid status")?;
    println!("response status={status} ip={ip}");
    let mut location = None;
    let mut chunked = false;
    loop {
        let line = bounded_line(&mut reader, &mut remaining)?;
        if line.is_empty() {
            break;
        }
        let (name, value) = line.split_once(':').ok_or("invalid header")?;
        if name.eq_ignore_ascii_case("location") {
            location = Some(value.trim().to_owned());
        }
        if name.eq_ignore_ascii_case("transfer-encoding") && !value.trim().eq_ignore_ascii_case("identity") {
            if !value.trim().eq_ignore_ascii_case("chunked") {
                return Err("unsupported transfer-encoding".into());
            }
            chunked = true;
        }
    }
    if (300..400).contains(&status) {
        return Ok((status, ip.to_string(), 0, Some(location.ok_or("redirect missing Location")?)));
    }
    if chunked {
        let mut count = 0usize;
        let mut buffer = [0u8; 8192];
        loop {
            if start.elapsed() >= Duration::from_secs(12) {
                return Err("total timeout".into());
            }
            let mut line_limit = 8192;
            let line = bounded_line(&mut reader, &mut line_limit)?;
            let size = usize::from_str_radix(line.split(';').next().unwrap_or("").trim(), 16)
                .map_err(|_| "invalid chunk size")?;
            if size == 0 {
                let mut trailers_limit = 65536;
                while !bounded_line(&mut reader, &mut trailers_limit)?.is_empty() {}
                return Ok((status, ip.to_string(), count, None));
            }
            if size > max.saturating_sub(count) {
                return Err(format!("body exceeds limit ({max} bytes)"));
            }
            let mut left = size;
            while left > 0 {
                if start.elapsed() >= Duration::from_secs(12) {
                    return Err("total timeout".into());
                }
                let amount = left.min(buffer.len());
                let n = reader.read(&mut buffer[..amount]).map_err(|e| format!("read: {e}"))?;
                if n == 0 {
                    return Err("truncated chunk".into());
                }
                count += n;
                left -= n;
            }
            let mut ending = [0; 2];
            reader.read_exact(&mut ending).map_err(|e| e.to_string())?;
            if ending != *b"\r\n" {
                return Err("invalid chunk terminator".into());
            }
        }
    }
    let mut count = 0usize;
    let mut buffer = [0u8; 8192];
    loop {
        if start.elapsed() >= Duration::from_secs(12) {
            return Err("total timeout".into());
        }
        let capacity = max.saturating_sub(count).saturating_add(1).min(buffer.len());
        let n = reader.read(&mut buffer[..capacity]).map_err(|e| format!("read: {e}"))?;
        if n == 0 {
            break;
        }
        count += n;
        if count > max {
            return Err(format!("body exceeds limit ({max} bytes)"));
        }
    }
    Ok((status, ip.to_string(), count, None))
}
