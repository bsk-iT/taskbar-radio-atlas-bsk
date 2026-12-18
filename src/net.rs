use std::fmt;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Debug)]
pub enum Error {
    InvalidUrl(String),
    Guard(crate::netguard::GuardError),
    Io(io::Error),
    Tls(String),
    Protocol(String),
    TooLarge(usize),
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUrl(e) => write!(f, "invalid URL: {e}"),
            Self::Guard(e) => write!(f, "destination rejected: {e}"),
            Self::Io(e) => write!(f, "network error: {e}"),
            Self::Tls(e) => write!(f, "TLS error: {e}"),
            Self::Protocol(e) => write!(f, "HTTP error: {e}"),
            Self::TooLarge(n) => write!(f, "body exceeds limit ({n} bytes)"),
        }
    }
}
impl std::error::Error for Error {}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

#[derive(Clone, Debug)]
pub struct Options {
    pub connect_timeout: Duration,
    pub timeout: Duration,
    pub max_body: usize,
    pub https_only: bool,
    pub allow_fake_ip: bool,
    /// User-configured private destinations (Subsonic LAN server): skip the public-only rule
    /// (cloud metadata stays blocked). Off for all directory/catalog traffic.
    pub allow_private: bool,
    pub headers: Vec<(String, String)>,
    /// Endless bodies (radio streams): once headers arrive, each read waits up to this long
    /// instead of counting against `timeout`.
    pub idle_timeout: Option<Duration>,
    /// Lets another thread abort the request at any point after the TCP connect.
    pub cancel: Option<Arc<Cancel>>,
    #[cfg(test)]
    pub(crate) allow_loopback_for_tests: bool,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(4),
            timeout: Duration::from_secs(12),
            max_body: 4_194_304,
            https_only: false,
            allow_fake_ip: false,
            allow_private: false,
            headers: Vec::new(),
            idle_timeout: None,
            cancel: None,
            #[cfg(test)]
            allow_loopback_for_tests: false,
        }
    }
}
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}
impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        header(&self.headers, name)
    }
}
pub struct Stream {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub reader: Box<dyn Read + Send>,
}

/// Cancellation handle: `cancel` shuts down the current connection (unblocking TLS, header and
/// body reads on other threads) and refuses later ones. DNS and the TCP connect itself still run
/// to their own timeouts.
#[derive(Debug, Default)]
pub struct Cancel {
    socket: std::sync::Mutex<Option<TcpStream>>,
    cancelled: AtomicBool,
}
impl Cancel {
    pub fn cancel(&self) {
        let mut socket = self.socket.lock().unwrap();
        self.cancelled.store(true, Ordering::Relaxed);
        if let Some(socket) = socket.take() {
            let _ = socket.shutdown(std::net::Shutdown::Both);
        }
    }
    fn attach(&self, socket: &TcpStream) -> io::Result<()> {
        let mut slot = self.socket.lock().unwrap();
        if self.cancelled.load(Ordering::Relaxed) {
            return Err(io::Error::new(io::ErrorKind::ConnectionAborted, "cancelled"));
        }
        *slot = Some(socket.try_clone()?);
        Ok(())
    }
}

#[derive(Clone)]
struct Url {
    secure: bool,
    host: String,
    port: u16,
    authority: String,
    target: String,
}
impl Url {
    fn parse(input: &str) -> Result<Self, Error> {
        let (scheme, rest) = input.split_once("://").ok_or_else(|| Error::InvalidUrl("missing scheme".into()))?;
        let secure = if scheme.eq_ignore_ascii_case("https") {
            true
        } else if scheme.eq_ignore_ascii_case("http") {
            false
        } else {
            return Err(Error::InvalidUrl("unsupported scheme".into()));
        };
        if rest.contains('#') || rest.bytes().any(|b| b <= 32 || b == 127) {
            return Err(Error::InvalidUrl("fragment or whitespace forbidden".into()));
        }
        let end = rest.find(['/', '?']).unwrap_or(rest.len());
        let authority = &rest[..end];
        if authority.is_empty() || authority.contains('@') {
            return Err(Error::InvalidUrl("invalid authority".into()));
        }
        let (host, port) = if let Some(ip) = authority.strip_prefix('[') {
            let (host, suffix) = ip.split_once(']').ok_or_else(|| Error::InvalidUrl("invalid IPv6 address".into()))?;
            host.parse::<std::net::Ipv6Addr>().map_err(|_| Error::InvalidUrl("invalid IPv6 address".into()))?;
            (
                host,
                if suffix.is_empty() {
                    None
                } else {
                    Some(suffix.strip_prefix(':').ok_or_else(|| Error::InvalidUrl("invalid port".into()))?)
                },
            )
        } else {
            match authority.rsplit_once(':') {
                Some((h, p)) => (h, Some(p)),
                None => (authority, None),
            }
        };
        if host.is_empty() || (!authority.starts_with('[') && host.contains(':')) {
            return Err(Error::InvalidUrl("invalid host".into()));
        }
        let port = match port {
            Some(p) => {
                p.parse::<u16>().ok().filter(|p| *p != 0).ok_or_else(|| Error::InvalidUrl("invalid port".into()))?
            }
            None => {
                if secure {
                    443
                } else {
                    80
                }
            }
        };
        let target = match &rest[end..] {
            "" => "/".to_string(),
            s if s.starts_with('?') => format!("/{s}"),
            s => s.to_string(),
        };
        Ok(Self { secure, host: host.to_string(), port, authority: authority.to_string(), target })
    }
    fn resolve(&self, location: &str) -> Result<Self, Error> {
        if location.is_empty() {
            return Ok(self.clone());
        }
        if location.contains("://") {
            return Self::parse(location);
        }
        let scheme = if self.secure { "https" } else { "http" };
        if location.starts_with("//") {
            return Self::parse(&format!("{scheme}:{location}"));
        }
        let path = if location.starts_with('/') {
            location.to_string()
        } else if location.starts_with('?') {
            format!("{}{}", self.target.split('?').next().unwrap_or("/"), location)
        } else {
            let base = self.target.split('?').next().unwrap_or("/");
            format!("{}{}", &base[..base.rfind('/').unwrap_or(0) + 1], location)
        };
        let (p, q) = path.split_once('?').map_or((path.as_str(), ""), |(p, _)| (p, &path[p.len()..]));
        let mut parts = Vec::new();
        for part in p.split('/').skip(1) {
            match part {
                "." => {}
                ".." => {
                    parts.pop();
                }
                _ => parts.push(part),
            }
        }
        let trailing = p.ends_with('/') || p.ends_with("/.") || p.ends_with("/..");
        let mut normalized = format!("/{}", parts.join("/"));
        if trailing && !normalized.ends_with('/') {
            normalized.push('/');
        }
        Self::parse(&format!("{scheme}://{}{normalized}{q}", self.authority))
    }
}
trait Transport: Read + Write + Send {}
impl<T: Read + Write + Send> Transport for T {}
#[derive(Debug)]
struct Deadline {
    socket: TcpStream,
    deadline: Instant,
    idle: Option<Duration>,
    in_body: Arc<AtomicBool>,
    cancel: Option<Arc<Cancel>>,
}
impl Deadline {
    fn remaining(&self) -> io::Result<Duration> {
        if let (Some(idle), true) = (self.idle, self.in_body.load(Ordering::Relaxed)) {
            return Ok(idle);
        }
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "total timeout"))
    }
}
impl Read for Deadline {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        // Windows does not wake a blocked recv when another thread shuts the socket down, so a
        // cancellable read waits in short slices and checks the flag between them.
        const SLICE: Duration = Duration::from_millis(200);
        let until = Instant::now() + self.remaining()?;
        loop {
            if self.cancel.as_ref().is_some_and(|c| c.cancelled.load(Ordering::Relaxed)) {
                // Not `Interrupted`: read_exact and BufReader would retry that forever.
                return Err(io::Error::new(io::ErrorKind::ConnectionAborted, "cancelled"));
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "read timeout"));
            }
            self.socket.set_read_timeout(Some(if self.cancel.is_some() { left.min(SLICE) } else { left }))?;
            match self.socket.read(b) {
                Err(e)
                    if self.cancel.is_some()
                        && matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {}
                result => return result,
            }
        }
    }
}
impl Write for Deadline {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.socket.set_write_timeout(Some(self.remaining()?))?;
        self.socket.write(b)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.socket.set_write_timeout(Some(self.remaining()?))?;
        self.socket.flush()
    }
}
fn line(reader: &mut impl BufRead, remaining: &mut usize) -> io::Result<String> {
    let mut b = Vec::new();
    let n = reader.take((*remaining as u64).saturating_add(1)).read_until(b'\n', &mut b)?;
    if n > *remaining {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "headers exceed limit"));
    }
    *remaining -= n;
    if !b.ends_with(b"\r\n") {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid HTTP line"));
    }
    b.truncate(b.len() - 2);
    String::from_utf8(b).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid header encoding"))
}
struct Body {
    input: BufReader<Box<dyn Transport>>,
    kind: BodyKind,
}
enum BodyKind {
    Eof,
    Length(u64),
    Chunked { remaining: u64, ending: bool, done: bool },
}
impl Read for Body {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        match &mut self.kind {
            BodyKind::Eof => self.input.read(out),
            BodyKind::Length(left) => {
                if *left == 0 {
                    return Ok(0);
                }
                let count = out.len().min((*left).min(usize::MAX as u64) as usize);
                let n = self.input.read(&mut out[..count])?;
                if n == 0 {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "truncated body"));
                }
                *left -= n as u64;
                Ok(n)
            }
            BodyKind::Chunked { remaining, ending, done } => {
                if *done {
                    return Ok(0);
                }
                if *remaining == 0 {
                    if *ending {
                        let mut end = [0; 2];
                        self.input.read_exact(&mut end)?;
                        if end != *b"\r\n" {
                            return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid chunk terminator"));
                        }
                    }
                    let size = line(&mut self.input, &mut 8192)?;
                    *remaining = u64::from_str_radix(size.split(';').next().unwrap_or("").trim(), 16)
                        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid chunk size"))?;
                    if *remaining == 0 {
                        let mut limit = 65536;
                        while !line(&mut self.input, &mut limit)?.is_empty() {}
                        *done = true;
                        return Ok(0);
                    }
                    *ending = true;
                }
                let count = out.len().min((*remaining).min(usize::MAX as u64) as usize);
                let n = self.input.read(&mut out[..count])?;
                if n == 0 {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "truncated chunk"));
                }
                *remaining -= n as u64;
                Ok(n)
            }
        }
    }
}
fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
}
fn request(url: &Url, opts: &Options, deadline: Instant, method: &str, body: Option<&[u8]>) -> Result<Stream, Error> {
    let check_cancel = || match &opts.cancel {
        Some(cancel) if cancel.cancelled.load(Ordering::Relaxed) => {
            Err(io::Error::new(io::ErrorKind::ConnectionAborted, "cancelled"))
        }
        _ => Ok(()),
    };
    check_cancel()?;
    // DNS is synchronous in netguard, so it can outlast the request deadline.
    #[cfg(test)]
    let addresses: Vec<SocketAddr> = if opts.allow_loopback_for_tests && url.host == "localhost" {
        vec![SocketAddr::from(([127, 0, 0, 1], url.port))]
    } else {
        crate::netguard::check_host_private(&url.host, url.port, opts.allow_fake_ip, opts.allow_private)
            .map_err(Error::Guard)?
    };
    #[cfg(not(test))]
    let addresses: Vec<SocketAddr> =
        crate::netguard::check_host_private(&url.host, url.port, opts.allow_fake_ip, opts.allow_private)
            .map_err(Error::Guard)?;
    let mut last = None;
    let mut socket = None;
    for addr in addresses {
        check_cancel()?;
        let left = deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "total timeout"))?;
        match TcpStream::connect_timeout(&addr, left.min(opts.connect_timeout)) {
            Ok(s) => {
                socket = Some(s);
                break;
            }
            Err(e) => last = Some(e),
        }
    }
    let in_body = Arc::new(AtomicBool::new(false));
    let socket = Deadline {
        socket: socket
            .ok_or_else(|| last.unwrap_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no addresses")))?,
        deadline,
        idle: opts.idle_timeout,
        in_body: in_body.clone(),
        cancel: opts.cancel.clone(),
    };
    if let Some(cancel) = &opts.cancel {
        cancel.attach(&socket.socket)?;
    }
    let mut stream: Box<dyn Transport> = if url.secure {
        Box::new(
            native_tls::TlsConnector::new()
                .map_err(|e| Error::Tls(e.to_string()))?
                .connect(&url.host, socket)
                .map_err(|e| Error::Tls(e.to_string()))?,
        )
    } else {
        Box::new(socket)
    };
    write!(stream, "{} {} HTTP/1.1\r\nHost: {}\r\n", method, url.target, url.authority)?;
    // A caller-supplied User-Agent (Innertube device clients) replaces ours: two UA lines
    // would make the client identity ambiguous to the server.
    if !opts.headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("User-Agent")) {
        write!(
            stream,
            "User-Agent: taskbar-radio-atlas-bsk/{} (https://github.com/bsk-iT/taskbar-radio-atlas-bsk)\r\n",
            env!("CARGO_PKG_VERSION")
        )?;
    }
    write!(stream, "Accept: */*\r\nConnection: close\r\n")?;
    if let Some(body) = body {
        write!(stream, "Content-Length: {}\r\n", body.len())?;
    }
    for (name, value) in &opts.headers {
        if name.is_empty()
            || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || value.bytes().any(|b| b < 32 || b == 127)
        {
            return Err(Error::Protocol("invalid request header".into()));
        }
        write!(stream, "{name}: {value}\r\n")?;
    }
    write!(stream, "\r\n")?;
    if let Some(body) = body {
        stream.write_all(body)?;
    }
    let mut input = BufReader::new(stream);
    let mut limit = 65536;
    let status_line = line(&mut input, &mut limit)?;
    let mut fields = status_line.split_whitespace();
    if !matches!(fields.next(), Some("HTTP/1.0" | "HTTP/1.1" | "ICY")) {
        return Err(Error::Protocol("unsupported status line".into()));
    }
    let status = fields
        .next()
        .filter(|s| s.len() == 3)
        .and_then(|s| s.parse::<u16>().ok())
        .filter(|s| (100..=999).contains(s))
        .ok_or_else(|| Error::Protocol("invalid status".into()))?;
    let mut headers = Vec::new();
    loop {
        let l = line(&mut input, &mut limit)?;
        if l.is_empty() {
            break;
        }
        let (name, value) = l.split_once(':').ok_or_else(|| Error::Protocol("invalid header".into()))?;
        if name.is_empty() {
            return Err(Error::Protocol("invalid header".into()));
        }
        headers.push((name.to_string(), value.trim().to_string()));
    }
    let transfer = header(&headers, "transfer-encoding");
    let kind = if let Some(encoding) = transfer {
        if !encoding.eq_ignore_ascii_case("chunked") {
            return Err(Error::Protocol("unsupported transfer encoding".into()));
        }
        BodyKind::Chunked { remaining: 0, ending: false, done: false }
    } else if let Some(length) = header(&headers, "content-length") {
        BodyKind::Length(length.parse().map_err(|_| Error::Protocol("invalid content length".into()))?)
    } else {
        BodyKind::Eof
    };
    in_body.store(true, Ordering::Relaxed);
    Ok(Stream { status, headers, reader: Box::new(Body { input, kind }) })
}
pub fn open(url: &str, opts: &Options) -> Result<Stream, Error> {
    open_method(url, opts, "GET", None)
}

/// One request with a body (ListenBrainz submit). Redirects are only replayed when the method
/// survives them (307/308); anything else is returned to the caller as-is.
pub fn post(url: &str, opts: &Options, body: &[u8]) -> Result<Response, Error> {
    let stream = open_method(url, opts, "POST", Some(body))?;
    read_response(stream, opts)
}

fn open_method(url: &str, opts: &Options, method: &str, body: Option<&[u8]>) -> Result<Stream, Error> {
    let mut url = Url::parse(url)?;
    let deadline = Instant::now().checked_add(opts.timeout).ok_or_else(|| Error::Protocol("invalid timeout".into()))?;
    let mut method = method;
    let mut body = body;
    for hop in 0..=3 {
        if opts.https_only && !url.secure {
            return Err(Error::InvalidUrl("HTTPS required".into()));
        }
        let response = request(&url, opts, deadline, method, body)?;
        if !matches!(response.status, 301 | 302 | 303 | 307 | 308) {
            return Ok(response);
        }
        // A POST is only replayed verbatim on 307/308; other redirects end the request here
        // instead of silently changing method or dropping the body.
        if method == "POST" && !matches!(response.status, 307 | 308) {
            return Ok(response);
        }
        if hop == 3 {
            return Err(Error::Protocol("too many redirects".into()));
        }
        let location =
            header(&response.headers, "location").ok_or_else(|| Error::Protocol("redirect missing Location".into()))?;
        if method == "POST" && response.status == 303 {
            method = "GET";
            body = None;
        }
        url = url.resolve(location)?;
    }
    unreachable!()
}
pub fn get(url: &str, opts: &Options) -> Result<Response, Error> {
    read_response(open(url, opts)?, opts)
}

fn read_response(stream: Stream, opts: &Options) -> Result<Response, Error> {
    let mut body = Vec::new();
    stream.reader.take((opts.max_body as u64).saturating_add(1)).read_to_end(&mut body)?;
    if body.len() > opts.max_body {
        return Err(Error::TooLarge(opts.max_body));
    }
    Ok(Response { status: stream.status, headers: stream.headers, body })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    fn serve(responses: Vec<Vec<u8>>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            for response in responses {
                let (mut socket, _) = listener.accept().unwrap();
                {
                    let mut reader = BufReader::new(&mut socket);
                    let mut request = String::new();
                    loop {
                        request.clear();
                        if reader.read_line(&mut request).unwrap() == 0 || request == "\r\n" {
                            break;
                        }
                    }
                }
                let _ = socket.write_all(&response);
            }
        });
        format!("http://localhost:{port}/start")
    }
    fn options() -> Options {
        Options { allow_loopback_for_tests: true, ..Options::default() }
    }
    #[test]
    fn cancel_unblocks_headers_and_body_and_refuses_later_requests() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            let mut held = Vec::new();
            // A silent server, then a stream. The refused retry in between never connects, so a
            // third accept would mean the cancelled handle still opened a socket.
            for reply in [&b""[..], b"ICY 200 OK\r\n\r\n"] {
                let (mut socket, _) = listener.accept().unwrap();
                socket.write_all(reply).unwrap();
                held.push(socket); // keep silent and open
            }
            thread::sleep(Duration::from_secs(20));
        });
        let url = format!("http://localhost:{port}/");
        let cancel_soon = |cancel: Arc<Cancel>| {
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(200));
                cancel.cancel();
            })
        };
        let opts = |cancel: &Arc<Cancel>| Options {
            timeout: Duration::from_secs(20),
            idle_timeout: Some(Duration::from_secs(20)),
            cancel: Some(cancel.clone()),
            ..options()
        };
        // Waiting for headers.
        let cancel = Arc::new(Cancel::default());
        let started = Instant::now();
        cancel_soon(cancel.clone());
        assert!(open(&url, &opts(&cancel)).is_err());
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(open(&url, &opts(&cancel)).is_err(), "a cancelled handle refuses new connections");
        // Waiting inside an endless body.
        let cancel = Arc::new(Cancel::default());
        let mut stream = open(&url, &opts(&cancel)).unwrap();
        let started = Instant::now();
        cancel_soon(cancel.clone());
        assert!(!matches!(stream.reader.read(&mut [0; 16]), Ok(n) if n > 0));
        assert!(started.elapsed() < Duration::from_secs(5));
    }
    #[test]
    fn http_and_icy() {
        for status in ["HTTP/1.0 200 OK", "HTTP/1.1 200 OK", "ICY 200 OK"] {
            let url = serve(vec![format!("{status}\r\nContent-Length: 5\r\n\r\nhello").into_bytes()]);
            let result = get(&url, &options()).unwrap();
            assert_eq!(result.status, 200);
            assert_eq!(result.body, b"hello");
        }
    }
    #[test]
    fn chunked_and_limits() {
        let url = serve(vec![
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nhe\r\n3\r\nllo\r\n0\r\n\r\n".to_vec()
        ]);
        assert_eq!(get(&url, &options()).unwrap().body, b"hello");
        let url = serve(vec![b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello".to_vec()]);
        assert!(matches!(get(&url, &Options { max_body: 4, ..options() }), Err(Error::TooLarge(4))));
        let url = serve(vec![format!("HTTP/1.1 200 OK\r\nX: {}\r\n\r\n", "x".repeat(65536)).into_bytes()]);
        assert!(get(&url, &options()).is_err());
    }
    #[test]
    fn redirects_revalidate_and_resolve() {
        let url = serve(vec![
            b"HTTP/1.1 302 Found\r\nLocation: next\r\n\r\n".to_vec(),
            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok".to_vec(),
        ]);
        assert_eq!(get(&url, &options()).unwrap().body, b"ok");
        let url = serve(vec![b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1/\r\n\r\n".to_vec()]);
        assert!(matches!(get(&url, &options()), Err(Error::Guard(_))));
        assert!(!Url::parse("https://example.org/").unwrap().resolve("http://example.org/").unwrap().secure);
        assert!(matches!(
            open("http://localhost/", &Options { https_only: true, ..options() }),
            Err(Error::InvalidUrl(_))
        ));
    }
    #[test]
    fn rejects_userinfo_and_fragment() {
        assert!(Url::parse("http://user@example.org/").is_err());
        assert!(Url::parse("http://example.org/#fragment").is_err());
        let url = Url::parse("http://[::1]:8080/a//b?old").unwrap();
        assert_eq!(url.host, "::1");
        assert_eq!(url.resolve("../c").unwrap().target, "/a/c");
        assert_eq!(url.resolve("?new").unwrap().target, "/a//b?new");
        assert_eq!(url.resolve("").unwrap().target, "/a//b?old");
    }
}
