//! Just enough HTTP/1.1 for the document server: limited sizes, timeouts and
//! one request per connection.

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream},
    time::Duration,
};

const MAX_HEAD: u64 = 32 * 1024;
const MAX_BODY: u64 = 4 * 1024 * 1024;
const MAX_DOWNLOAD: u64 = 512 * 1024 * 1024;

pub struct Message {
    /// Request or status line.
    pub first: String,
    pub auth: String,
    pub body: Vec<u8>,
}

fn text(e: std::io::Error) -> String {
    e.to_string()
}

/// Read a request, or a response (whose body may run until the end).
fn read(s: &TcpStream, max: u64, response: bool) -> Result<Message, String> {
    let mut r = BufReader::new(s);
    let mut head = (&mut r).take(MAX_HEAD);
    let mut first = String::new();
    head.read_line(&mut first).map_err(text)?;
    let (mut len, mut chunked, mut auth) = (None, false, String::new());
    loop {
        let mut line = String::new();
        if head.read_line(&mut line).map_err(text)? == 0 {
            return Err("incomplete or oversized header".into());
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        let (k, v) = line.split_once(':').unwrap_or((line, ""));
        match k.to_ascii_lowercase().as_str() {
            "content-length" => len = Some(v.trim().parse::<u64>().map_err(|_| "bad length")?),
            "transfer-encoding" => chunked = v.to_ascii_lowercase().contains("chunked"),
            "authorization" => auth = v.trim().to_string(),
            _ => {}
        }
    }
    let mut body = vec![];
    if chunked {
        loop {
            let mut line = String::new();
            (&mut r).take(1024).read_line(&mut line).map_err(text)?;
            let size = u64::from_str_radix(line.split(';').next().unwrap_or("").trim(), 16).map_err(|_| "bad chunk")?;
            if size == 0 {
                break;
            }
            if size > max || body.len() as u64 + size > max {
                return Err("body too large".into());
            }
            let before = body.len() as u64;
            (&mut r).take(size).read_to_end(&mut body).map_err(text)?;
            let mut end = [0; 2];
            r.read_exact(&mut end).map_err(text)?;
            if body.len() as u64 != before + size || end != *b"\r\n" {
                return Err("bad chunk".into());
            }
        }
    } else if len.is_some() || response {
        let want = len.unwrap_or(max);
        if want > max {
            return Err("body too large".into());
        }
        r.take(want).read_to_end(&mut body).map_err(text)?;
        if len.is_some_and(|l| l != body.len() as u64) {
            return Err("the transfer was cut off".into());
        }
    }
    Ok(Message { first, auth, body })
}

pub fn read_request(s: &TcpStream) -> Result<Message, String> {
    s.set_read_timeout(Some(Duration::from_secs(15))).map_err(text)?;
    s.set_write_timeout(Some(Duration::from_secs(60))).map_err(text)?;
    read(s, MAX_BODY, false)
}

pub fn reply(mut s: &TcpStream, code: u16, mime: &str, body: &[u8]) {
    // no-referrer: the page's address holds the session token.
    let head = format!(
        "HTTP/1.1 {code} {}\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nCache-Control: no-store\r\n\
         Referrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
        if code == 200 { "OK" } else { "Error" },
        body.len()
    );
    let _ = s.write_all(head.as_bytes()).and_then(|_| s.write_all(body));
}

/// GET (no body) or POST JSON to a server on this computer; 200 answers only.
pub fn request(port: u16, target: &str, body: Option<&str>, timeout: Duration) -> Result<Vec<u8>, String> {
    if !target.starts_with('/') || target.bytes().any(|b| b <= b' ' || b == 0x7f) {
        return Err("bad address".into());
    }
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).map_err(text)?;
    s.set_read_timeout(Some(timeout)).map_err(text)?;
    s.set_write_timeout(Some(timeout)).map_err(text)?;
    let method = if body.is_some() { "POST" } else { "GET" };
    let body = body.unwrap_or("");
    write!(
        s,
        "{method} {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .map_err(text)?;
    let m = read(&s, MAX_DOWNLOAD, true)?;
    match m.first.split(' ').nth(1) {
        Some("200") => Ok(m.body),
        code => Err(format!("the document server answered {}", code.unwrap_or("nothing"))),
    }
}
