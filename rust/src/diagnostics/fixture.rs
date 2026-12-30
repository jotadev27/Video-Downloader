//! A small local web server for self-tests.

use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::time::Duration;
use std::{fs, io, thread};

struct State {
    root: PathBuf,
    /// Media is refused without the cookie set by `/start`.
    needs_cookie: AtomicBool,
    /// Requests for media to refuse with 403 or to break half way.
    refuse: AtomicUsize,
    interrupt: AtomicUsize,
    requests: AtomicUsize,
    delay: AtomicUsize,
    closing: AtomicBool,
}

/// Serves one folder on a random local port until dropped.
pub struct Fixture {
    port: u16,
    state: Arc<State>,
}

impl Fixture {
    /// # Errors
    /// Fails when the system refuses a local port.
    pub fn start(root: &Path) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        let state = Arc::new(State {
            root: root.into(), needs_cookie: AtomicBool::default(), refuse: AtomicUsize::default(),
            interrupt: AtomicUsize::default(), requests: AtomicUsize::default(),
            delay: AtomicUsize::default(), closing: AtomicBool::default(),
        });
        let shared = Arc::clone(&state);
        thread::spawn(move || {
            for stream in listener.incoming().map_while(Result::ok) {
                if shared.closing.load(SeqCst) {
                    break;
                }
                let state = Arc::clone(&shared);
                thread::spawn(move || serve(&stream, &state));
            }
        });
        Ok(Self { port, state })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn link(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    pub fn require_cookie(&self, value: bool) {
        self.state.needs_cookie.store(value, SeqCst);
    }

    /// Answer 403 to the next media requests.
    pub fn refuse_next(&self, count: usize) {
        self.state.refuse.store(count, SeqCst);
    }

    /// Close the connection half way through the next media answers.
    pub fn interrupt_next(&self, count: usize) {
        self.state.interrupt.store(count, SeqCst);
    }

    /// Wait before answering each media request, like a distant server.
    pub fn set_delay(&self, milliseconds: usize) {
        self.state.delay.store(milliseconds, SeqCst);
    }

    pub fn media_requests(&self) -> usize {
        self.state.requests.load(SeqCst)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.state.closing.store(true, SeqCst);
        // Wake the listener so its thread can end.
        let _ = TcpStream::connect((Ipv4Addr::LOCALHOST, self.port));
    }
}

fn take_one(counter: &AtomicUsize) -> bool {
    counter.try_update(SeqCst, SeqCst, |count| count.checked_sub(1)).is_ok()
}

/// Answer requests on one connection until the client closes it.
fn serve(stream: &TcpStream, state: &State) -> io::Result<()> {
    let _ = stream.set_nodelay(true);
    let mut reader = BufReader::new(stream.try_clone()?);
    loop {
        let (mut path, mut cookie, mut range) = (String::new(), false, None);
        let mut line = String::new();
        while { line.clear(); reader.read_line(&mut line)? } > 0 && !line.trim().is_empty() {
            let lower = line.to_ascii_lowercase();
            if path.is_empty() {
                path = line.split(' ').nth(1).unwrap_or("/").split('?').next().unwrap_or("/").into();
            } else if lower.starts_with("cookie:") {
                cookie = lower.contains("diagnostic=temporary");
            } else if let Some(value) = lower.strip_prefix("range: bytes=") {
                range = value.trim().split_once('-').map(|(from, to)| (from.parse::<u64>().unwrap_or(0), to.parse::<u64>().ok()));
            }
        }
        if path.is_empty() {
            return Ok(());
        }
        answer(stream, state, &path, cookie, range)?;
    }
}

fn answer(mut stream: &TcpStream, state: &State, path: &str, cookie: bool, range: Option<(u64, Option<u64>)>) -> io::Result<()> {
    let redirect = match path {
        "/start" => Some("Location: /page.html\r\nSet-Cookie: diagnostic=temporary; Path=/; HttpOnly"),
        "/redirect-to-sample" => Some("Location: /sample.mp4"),
        _ => None,
    };
    if let Some(fields) = redirect {
        return write!(stream, "HTTP/1.1 302 Found\r\n{fields}\r\nContent-Length: 0\r\n\r\n");
    }
    let extension = path.rsplit('.').next().unwrap_or_default();
    let is_media = matches!(extension, "mp4" | "m3u8" | "ts" | "bin" | "m4s" | "mpd");
    if is_media {
        state.requests.fetch_add(1, SeqCst);
        thread::sleep(Duration::from_millis(state.delay.load(SeqCst) as u64));
        if (state.needs_cookie.load(SeqCst) && !cookie) || take_one(&state.refuse) {
            return write!(stream, "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n");
        }
    }
    let file = state.root.join(path.trim_start_matches('/'));
    let Ok(mut file) = fs::File::open(file).and_then(|file| if file.metadata()?.is_file() { Ok(file) } else { Err(io::ErrorKind::NotFound.into()) }) else {
        return write!(stream, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
    };
    let size = file.metadata()?.len();
    let mime = match extension {
        "html" => "text/html",
        "mp4" => "video/mp4",
        "m3u8" => "application/vnd.apple.mpegurl",
        _ => "application/octet-stream",
    };
    let (start, end) = match range {
        Some((start, _)) if start >= size => {
            return write!(stream, "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\n\r\n");
        }
        Some((start, end)) => (start, end.map_or(size, |end| (end + 1).min(size))),
        None => (0, size),
    };
    let status = if range.is_some() { format!("206 Partial Content\r\nContent-Range: bytes {start}-{}/{size}", end - 1) } else { "200 OK".into() };
    write!(stream, "HTTP/1.1 {status}\r\nContent-Type: {mime}\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\n\r\n", end - start)?;
    file.seek(SeekFrom::Start(start))?;
    let is_broken = is_media && end - start > 1 && take_one(&state.interrupt);
    let length = if is_broken { (end - start) / 2 } else { end - start };
    io::copy(&mut file.take(length), &mut stream)?;
    if is_broken { stream.shutdown(std::net::Shutdown::Both) } else { Ok(()) }
}
