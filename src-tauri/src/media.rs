//! A loopback-only HTTP server that streams original media files to the webview.
//!
//! Webviews stream `<video>` reliably over HTTP with range requests, but not through custom
//! URL schemes (WebKitGTK refuses). Access is limited three ways: it listens on 127.0.0.1 only,
//! every URL carries a random per-launch token, and requests must carry a matching `Host`
//! header (which defeats DNS rebinding). Only files already in the catalogue are served,
//! looked up by asset id, never by path.

use crate::catalogue::Db;
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    sync::Arc,
    thread,
};
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

pub struct MediaServer { port: u16, token: String }

impl MediaServer {
    pub fn start(db: Arc<Db>) -> anyhow::Result<Self> {
        let server = Server::http("127.0.0.1:0").map_err(|e| anyhow::anyhow!("Could not start the media server: {e}"))?;
        let port = server.server_addr().to_ip().ok_or_else(|| anyhow::anyhow!("Media server has no address"))?.port();
        let token = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
        let expected = token.clone();
        thread::spawn(move || {
            for request in server.incoming_requests() {
                // One thread per connection: players hold several open while seeking.
                let (db, token) = (Arc::clone(&db), expected.clone());
                thread::spawn(move || { let _ = respond(request, &db, &token, port); });
            }
        });
        Ok(Self { port, token })
    }

    pub fn url_for(&self, asset_id: &str) -> String {
        format!("http://127.0.0.1:{}/{}/{}", self.port, self.token, asset_id)
    }
}

fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("valid header")
}

fn status(request: Request, code: u16, extra: Vec<Header>) -> io::Result<()> {
    request.respond(Response::new(StatusCode(code), extra, io::empty(), Some(0), None))
}

/// `Ok(None)`: no usable Range header, serve everything. `Err`: unsatisfiable.
fn parse_range(value: Option<&str>, len: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some(spec) = value.and_then(|v| v.trim().strip_prefix("bytes=")) else { return Ok(None) };
    if spec.contains(',') { return Ok(None); } // multiple ranges: ignoring is allowed
    let Some((start, end)) = spec.split_once('-') else { return Ok(None) };
    let (start, end) = match (start.trim(), end.trim()) {
        ("", suffix) => {
            let n: u64 = suffix.parse().map_err(|_| ())?;
            if n == 0 || len == 0 { return Err(()); }
            (len.saturating_sub(n), len - 1)
        }
        (s, "") => (s.parse().map_err(|_| ())?, len.saturating_sub(1)),
        (s, e) => (s.parse().map_err(|_| ())?, e.parse::<u64>().map_err(|_| ())?.min(len.saturating_sub(1))),
    };
    if len == 0 || start > end || start >= len { return Err(()); }
    Ok(Some((start, end)))
}

fn respond(request: Request, db: &Db, token: &str, port: u16) -> io::Result<()> {
    if !matches!(request.method(), Method::Get | Method::Head) { return status(request, 405, vec![]); }
    let host_ok = request.headers().iter().any(|h| h.field.equiv("host")
        && matches!(h.value.as_str(), v if v == format!("127.0.0.1:{port}") || v == format!("localhost:{port}")));
    let url = request.url().split('?').next().unwrap_or("").to_string();
    let mut parts = url.trim_start_matches('/').split('/');
    let (given, id) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    // Every failure looks the same, so nothing leaks about what exists.
    if !host_ok || !same(given, token) || parts.next().is_some() { return status(request, 404, vec![]); }
    let Ok(asset) = db.asset_file(id) else { return status(request, 404, vec![]) };
    let Ok(mut file) = File::open(&asset.path) else { return status(request, 404, vec![]) };
    let len = file.metadata()?.len();

    let range_header = request.headers().iter().find(|h| h.field.equiv("range")).map(|h| h.value.as_str().to_string());
    let mime = mime_guess::from_path(&asset.path).first_raw().unwrap_or("application/octet-stream");
    let mut headers = vec![header("Content-Type", mime), header("Accept-Ranges", "bytes"), header("Cache-Control", "no-store"),
        header("X-Content-Type-Options", "nosniff")];
    match parse_range(range_header.as_deref(), len) {
        Err(()) => status(request, 416, vec![header("Content-Range", &format!("bytes */{len}"))]),
        Ok(None) => request.respond(Response::new(StatusCode(200), headers, file, Some(len as usize), None)),
        Ok(Some((start, end))) => {
            file.seek(SeekFrom::Start(start))?;
            let n = end - start + 1;
            headers.push(header("Content-Range", &format!("bytes {start}-{end}/{len}")));
            request.respond(Response::new(StatusCode(206), headers, file.take(n), Some(n as usize), None))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io::Write, net::TcpStream};

    const CLIP: &[u8] = include_bytes!("../fixtures/clip.mp4");

    struct Reply { code: u16, headers: String, body: Vec<u8> }
    fn http(port: u16, method: &str, path: &str, host: &str, range: Option<&str>) -> Reply {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let range = range.map(|r| format!("Range: {r}\r\n")).unwrap_or_default();
        write!(s, "{method} {path} HTTP/1.1\r\nHost: {host}\r\n{range}Connection: close\r\n\r\n").unwrap();
        let mut raw = Vec::new();
        s.read_to_end(&mut raw).unwrap();
        let split = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let head = String::from_utf8_lossy(&raw[..split]).to_string();
        Reply { code: head.split(' ').nth(1).unwrap().parse().unwrap(), headers: head.to_lowercase(), body: raw[split + 4..].to_vec() }
    }

    fn setup() -> (tempfile::TempDir, MediaServer, String) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("v");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("clip.mp4"), CLIP).unwrap();
        let db = Arc::new(Db::open(temp.path().join("c.sqlite"), temp.path().join("cache")).unwrap());
        let source = db.add_source(&root).unwrap();
        db.scan_source(&source).unwrap();
        let id = db.list_assets("", "all", 0, 5).unwrap().items.remove(0).id;
        (temp, MediaServer::start(db).unwrap(), id)
    }

    fn path_of(server: &MediaServer, id: &str) -> (u16, String, String) {
        let url = server.url_for(id);
        let rest = url.strip_prefix("http://127.0.0.1:").unwrap();
        let (port, path) = rest.split_once('/').unwrap();
        (port.parse().unwrap(), format!("/{path}"), format!("127.0.0.1:{port}"))
    }

    #[test]
    fn serves_whole_files_and_byte_ranges() {
        let (_t, server, id) = setup();
        let (port, path, host) = path_of(&server, &id);
        let n = CLIP.len();

        let all = http(port, "GET", &path, &host, None);
        assert_eq!(all.code, 200);
        assert!(all.headers.contains("content-type: video/mp4") && all.headers.contains("accept-ranges: bytes"));
        assert_eq!(all.body, CLIP);

        let first = http(port, "GET", &path, &host, Some("bytes=0-99"));
        assert_eq!(first.code, 206);
        assert!(first.headers.contains(&format!("content-range: bytes 0-99/{n}")));
        assert_eq!(first.body, &CLIP[..100]);

        assert_eq!(http(port, "GET", &path, &host, Some(&format!("bytes={}-", n - 70))).body, &CLIP[n - 70..]);
        assert_eq!(http(port, "GET", &path, &host, Some("bytes=-50")).body, &CLIP[n - 50..]);
        assert_eq!(http(port, "GET", &path, &host, Some(&format!("bytes=5-{}", n * 10))).body, &CLIP[5..]);
        assert_eq!(http(port, "GET", &path, &host, Some(&format!("bytes={n}-"))).code, 416);
        assert_eq!(http(port, "GET", &path, &host, Some("bytes=9-3")).code, 416);
        assert!(http(port, "HEAD", &path, &host, None).body.is_empty());
    }

    #[test]
    fn refuses_anything_without_the_token_host_or_a_real_asset() {
        let (_t, server, id) = setup();
        let (port, path, host) = path_of(&server, &id);
        let wrong_token = format!("/{}/{id}", "0".repeat(64));
        assert_eq!(http(port, "GET", &wrong_token, &host, None).code, 404);
        assert_eq!(http(port, "GET", &format!("/{}", path.split('/').nth(1).unwrap()), &host, None).code, 404);
        assert_eq!(http(port, "GET", &path, "evil.example", None).code, 404, "DNS rebinding");
        assert_eq!(http(port, "GET", &path, &format!("127.0.0.1:{}", port + 1), None).code, 404);
        let token = path.split('/').nth(1).unwrap();
        for bad in ["nope", "..%2F..%2Fetc%2Fpasswd", "../../etc/passwd", ""] {
            assert_eq!(http(port, "GET", &format!("/{token}/{bad}"), &host, None).code, 404, "{bad}");
        }
        assert_eq!(http(port, "GET", &format!("{path}/extra"), &host, None).code, 404);
        assert_eq!(http(port, "POST", &path, &host, None).code, 405);
        assert_eq!(http(port, "GET", &path, &host, None).code, 200);
    }
}
