//! The dashboard server. It can delete boards, so it answers only pages it served itself.

use crate::store::Store;
use serde_json::Value;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Arc;
use std::thread;
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

const PAGE: &str = include_str!("page.html");
const MAX_ANSWERS: u64 = 20 * 1024 * 1024;

type Body = Box<dyn Read + Send>;
type Reply = Result<Response<Body>, (u16, String)>;

pub fn address(port: u16) -> String {
    format!("http://localhost:{port}/")
}

pub fn serve(store: Store, port: u16, ready: impl FnOnce()) -> Result<(), String> {
    let server = Server::http(("127.0.0.1", port)).map_err(|e| {
        format!(
            "Can't use port {port}: {e}.\nIf the dashboard is already running, open {}. Otherwise pick another port with --port",
            address(port)
        )
    })?;
    let (server, store) = (Arc::new(server), Arc::new(store));
    ready();
    {
        let store = store.clone();
        thread::spawn(move || store.keep_compressing());
    }
    let workers: Vec<_> = (0..8)
        .map(|_| {
            let (server, store) = (server.clone(), store.clone());
            thread::spawn(move || {
                while let Ok(mut request) = server.recv() {
                    let response = answer(&store, port, &mut request).unwrap_or_else(|(code, message)| {
                        reply(code, "text/plain; charset=utf-8", message.into_bytes())
                    });
                    // The browser closes video requests early all the time.
                    let _ = request.respond(response);
                }
            })
        })
        .collect();
    for worker in workers {
        let _ = worker.join();
    }
    Ok(())
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name, value).expect("header text is ASCII")
}

fn reply(code: u16, kind: &str, body: Vec<u8>) -> Response<Body> {
    let length = body.len();
    let headers = vec![
        header("Content-Type", kind),
        header("Cache-Control", "no-store"),
        header("X-Content-Type-Options", "nosniff"),
        header("X-Frame-Options", "DENY"),
    ];
    Response::new(StatusCode(code), headers, Box::new(std::io::Cursor::new(body)), Some(length), None)
}

fn json(value: &Value) -> Response<Body> {
    reply(200, "application/json", value.to_string().into_bytes())
}

fn get<'a>(request: &'a Request, name: &'static str) -> Option<&'a str> {
    let found = request.headers().iter().find(|h| h.field.equiv(name))?;
    Some(found.value.as_str())
}

fn answer(store: &Store, port: u16, request: &mut Request) -> Reply {
    let missing = || (404, "Not found".to_string());
    // A strange Host means another site pointed its own name at this computer.
    let host = get(request, "Host").unwrap_or_default();
    if host == format!("127.0.0.1:{port}") {
        let mut response = reply(302, "text/plain", Vec::new());
        response.add_header(header("Location", &address(port)));
        return Ok(response);
    }
    if host != format!("localhost:{port}") {
        return Err((403, "Forbidden".to_string()));
    }
    let method = request.method().clone();
    if !matches!(method, Method::Get | Method::Head)
        && get(request, "Origin") != Some(address(port).trim_end_matches('/'))
    {
        return Err((403, "Forbidden".to_string()));
    }

    let url = request.url().split('?').next().unwrap_or_default().to_string();
    let path = url.strip_prefix('/').ok_or_else(missing)?;
    let parts = path.split('/').map(decode).collect::<Option<Vec<_>>>().ok_or_else(missing)?;
    let parts: Vec<_> = parts.iter().map(String::as_str).collect();
    let round = |n: &str| n.parse::<u32>().map_err(|_| missing());
    match (&method, parts.as_slice()) {
        (Method::Get | Method::Head, [""]) => {
            Ok(reply(200, "text/html; charset=utf-8", PAGE.as_bytes().to_vec()))
        }
        (Method::Get, ["api", "boards"]) => {
            Ok(json(&Value::from(store.list().map_err(|e| (500, e))?)))
        }
        (Method::Get, ["api", "boards", label, board, n]) => {
            store.round(label, board, round(n)?).map(|v| json(&v)).ok_or_else(missing)
        }
        (Method::Put, ["api", "boards", label, board, n]) => {
            let n = round(n)?;
            let mut body = Vec::new();
            request
                .as_reader()
                .take(MAX_ANSWERS)
                .read_to_end(&mut body)
                .map_err(|e| (400, e.to_string()))?;
            let answers: Value = serde_json::from_slice(&body).map_err(|e| (400, e.to_string()))?;
            store.save_answers(label, board, n, &answers).map_err(|e| (500, e))?;
            Ok(reply(204, "text/plain", Vec::new()))
        }
        (Method::Delete, ["api", "boards", label, board]) => {
            store.delete(label, board).map_err(|e| (500, e))?;
            Ok(reply(204, "text/plain", Vec::new()))
        }
        (Method::Get | Method::Head, ["media", label, board, file]) => {
            let path = store.media(label, board, file).ok_or_else(missing)?;
            send_file(&path, get(request, "Range")).map_err(|e| (500, e.to_string()))
        }
        _ => Err(missing()),
    }
}

/// Browsers ask for byte ranges when they seek in a video.
fn send_file(path: &Path, range: Option<&str>) -> std::io::Result<Response<Body>> {
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    let mut headers = vec![
        header("Content-Type", mime_type(path)),
        header("Accept-Ranges", "bytes"),
        // Files are named by their content, so a name never gets new content.
        header("Cache-Control", "private, max-age=31536000, immutable"),
        header("X-Content-Type-Options", "nosniff"),
        header("Cross-Origin-Resource-Policy", "same-origin"),
        // An SVG opened on its own could otherwise run scripts with access to the boards.
        header("Content-Security-Policy", "sandbox; default-src 'none'; style-src 'unsafe-inline'"),
    ];
    let Some((from, to)) = range.and_then(|range| parse_range(range, size)) else {
        return Ok(Response::new(StatusCode(200), headers, Box::new(file) as Body, Some(size as usize), None)
            .with_chunked_threshold(usize::MAX));
    };
    file.seek(SeekFrom::Start(from))?;
    let length = to - from + 1;
    headers.push(header("Content-Range", &format!("bytes {from}-{to}/{size}")));
    Ok(Response::new(StatusCode(206), headers, Box::new(file.take(length)) as Body, Some(length as usize), None)
        .with_chunked_threshold(usize::MAX))
}

fn parse_range(range: &str, size: u64) -> Option<(u64, u64)> {
    let (from, to) = range.strip_prefix("bytes=")?.split_once('-')?;
    let last = size.checked_sub(1)?;
    let (from, to) = match (from.parse::<u64>(), to.parse::<u64>()) {
        (Ok(from), Ok(to)) => (from, to.min(last)),
        (Ok(from), Err(_)) if to.is_empty() => (from, last),
        (Err(_), Ok(count)) if from.is_empty() => (size.saturating_sub(count), last),
        _ => return None,
    };
    (from <= to).then_some((from, to))
}

fn decode(part: &str) -> Option<String> {
    let mut out = Vec::new();
    let mut bytes = part.bytes();
    while let Some(byte) = bytes.next() {
        out.push(if byte == b'%' {
            let hex = [bytes.next()?, bytes.next()?];
            u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?
        } else {
            byte
        });
    }
    String::from_utf8(out).ok()
}

fn mime_type(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or_default() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "avif" => "image/avif",
        "svg" => "image/svg+xml",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "ogg" | "opus" => "audio/ogg",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "m4a" => "audio/mp4",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_stay_inside_the_file() {
        assert_eq!(parse_range("bytes=0-", 10), Some((0, 9)));
        assert_eq!(parse_range("bytes=2-4", 10), Some((2, 4)));
        assert_eq!(parse_range("bytes=2-400", 10), Some((2, 9)));
        assert_eq!(parse_range("bytes=-3", 10), Some((7, 9)));
        assert_eq!(parse_range("bytes=10-", 10), None);
        assert_eq!(parse_range("bytes=0-", 0), None);
        assert_eq!(parse_range("lines=1-2", 10), None);
    }

    #[test]
    fn decodes_addresses() {
        assert_eq!(decode("caf%C3%A9").as_deref(), Some("café"));
        assert_eq!(decode("a%2"), None);
        assert_eq!(decode("a%zz"), None);
    }
}
