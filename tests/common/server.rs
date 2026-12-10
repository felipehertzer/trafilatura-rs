//! A local HTTP server for the download tests (the fork's tests use `http.server` alike): each
//! connection in a thread of its own, its requests handed to a function that writes the answer.

use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// A request as the server read it.
#[derive(Clone, Debug)]
pub struct Request {
    pub method: String,
    pub path: String,
    /// Header names in small letters.
    pub headers: Vec<(String, String)>,
    /// The client's port, which tells connections apart.
    pub peer_port: u16,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(known, _)| known == name).map(|(_, value)| value.as_str())
    }
}

/// What the connection does after an answer.
pub enum After {
    /// Read the next request on it.
    Keep,
    Close,
}

/// A running server, stopped when dropped.
pub struct Server {
    pub base: String,
    address: SocketAddr,
    stop: Arc<AtomicBool>,
    /// Every request, in order.
    pub requests: Arc<Mutex<Vec<Request>>>,
}

impl Server {
    /// A server on 127.0.0.1 (a port of the system's choice) answering with `handler`.
    pub fn start(handler: impl Fn(&Request, &mut TcpStream) -> After + Send + Sync + 'static) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a local port");
        let address = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let requests: Arc<Mutex<Vec<Request>>> = Arc::new(Mutex::new(Vec::new()));
        let handler = Arc::new(handler);
        let (stopped, seen) = (stop.clone(), requests.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if stopped.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(stream) = stream else { continue };
                let (handler, seen) = (handler.clone(), seen.clone());
                std::thread::spawn(move || serve(stream, handler.as_ref(), &seen));
            }
        });
        Server { base: format!("http://{address}"), address, stop, requests }
    }

    /// The paths requested with a method, in order.
    pub fn hits(&self, method: &str, path: &str) -> usize {
        self.requests.lock().unwrap().iter().filter(|request| request.method == method && request.path == path).count()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // wake the listener
        let _ = TcpStream::connect(self.address);
    }
}

fn serve(
    stream: TcpStream,
    handler: &(dyn Fn(&Request, &mut TcpStream) -> After + Send + Sync),
    seen: &Mutex<Vec<Request>>,
) {
    let peer_port = stream.peer_addr().map_or(0, |peer| peer.port());
    let mut reader = BufReader::new(stream.try_clone().expect("a stream"));
    let mut writer = stream;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let mut words = line.split_whitespace();
        let (Some(method), Some(path)) = (words.next(), words.next()) else { return };
        let (method, path) = (method.to_owned(), path.to_owned());
        let mut headers = Vec::new();
        loop {
            let mut header = String::new();
            if reader.read_line(&mut header).unwrap_or(0) == 0 {
                return;
            }
            let header = header.trim_end();
            if header.is_empty() {
                break;
            }
            if let Some((name, value)) = header.split_once(':') {
                headers.push((name.trim().to_lowercase(), value.trim().to_owned()));
            }
        }
        let request = Request { method, path, headers, peer_port };
        seen.lock().unwrap().push(request.clone());
        if let After::Close = handler(&request, &mut writer) {
            let _ = writer.flush();
            return;
        }
    }
}

/// Write an answer with a Content-Length (no body for HEAD).
pub fn respond(stream: &mut TcpStream, request: &Request, status: u16, headers: &[(&str, &str)], body: &[u8]) -> After {
    let mut head = format!("HTTP/1.1 {status} {}\r\nContent-Length: {}\r\n", reason(status), body.len());
    for (name, value) in headers {
        let _ = write!(head, "{name}: {value}\r\n");
    }
    head.push_str("\r\n");
    let mut sent = head.into_bytes();
    if request.method != "HEAD" {
        sent.extend_from_slice(body);
    }
    if stream.write_all(&sent).is_err() {
        return After::Close;
    }
    let _ = stream.flush();
    After::Keep
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        404 => "Not Found",
        503 => "Service Unavailable",
        _ => "Status",
    }
}
