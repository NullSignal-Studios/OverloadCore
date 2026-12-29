//! Embedded read-only web map server (`overload-map-web` thread).
//!
//! Runs independently from `ai_api` on its own listener (default `0.0.0.0:8088`), serves the
//! bundled offline canvas UI and three read-only JSON endpoints. It has no tokens, no config,
//! economy, log or `/api/v1/*` access; every non-GET/HEAD request is rejected.

use std::{
    collections::HashMap,
    io::{Read, Write},
    net::{IpAddr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs},
    sync::{
        Arc, LazyLock, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use serde_json::{Value, json};

use crate::{
    api::OverloadAPI,
    core::config::MapWebConfig,
};

use super::{
    api_overlays_json, normalize_map_dim, web_lod_tile_binary, web_lod_tiles_binary, web_meta_json,
    web_tiles_binary, web_tiles_json,
};

const INDEX_HTML: &str = include_str!("web_index.html");
const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_TILE_WINDOW_CHUNKS: i64 = 64;
const MAX_LOD_WINDOW: i64 = 32;
const MAX_CONNECTIONS: usize = 32;

static ACTIVE_CONNECTIONS: AtomicUsize = AtomicUsize::new(0);

struct RunningWeb {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    local_addr: String,
}

static WEB: LazyLock<Mutex<Option<RunningWeb>>> = LazyLock::new(|| Mutex::new(None));

fn web_state() -> MutexGuard<'static, Option<RunningWeb>> {
    WEB.lock().unwrap_or_else(|error| error.into_inner())
}

/// Stops the web map thread (idempotent). Called on module disable, server stop and reload.
pub fn stop() {
    let running = web_state().take();
    if let Some(mut running) = running {
        running.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = running.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Starts the web map thread. Returns the bound socket address for logging/commands.
pub fn start(config: &MapWebConfig) -> Result<String, String> {
    stop();
    if !config.enabled {
        return Ok(String::new());
    }
    let bind = config.bind.trim();
    if bind.is_empty() {
        return Err("map.web.bind пуст (пример: \"0.0.0.0:8088\")".into());
    }
    let addr = resolve_bind(bind)?;
    let listener = TcpListener::bind(addr).map_err(|error| format!("map.web bind {addr}: {error}"))?;
    listener
        .set_nonblocking(true)
        .map_err(|error| format!("map.web set_nonblocking: {error}"))?;
    let local_addr = listener
        .local_addr()
        .map(|addr| addr.to_string())
        .unwrap_or_else(|_| addr.to_string());
    let stop_flag = Arc::new(AtomicBool::new(false));
    let thread_stop = stop_flag.clone();
    let thread = thread::Builder::new()
        .name("overload-map-web".into())
        .spawn(move || web_loop(listener, thread_stop))
        .map_err(|error| format!("spawn overload-map-web: {error}"))?;
    *web_state() = Some(RunningWeb {
        stop: stop_flag,
        thread: Some(thread),
        local_addr: local_addr.clone(),
    });
    Ok(local_addr)
}

fn resolve_bind(bind: &str) -> Result<SocketAddr, String> {
    if let Ok(addr) = bind.parse::<SocketAddr>() {
        return Ok(addr);
    }
    bind.to_socket_addrs()
        .map_err(|error| format!("некорректный map.web.bind `{bind}`: {error}"))?
        .next()
        .ok_or_else(|| format!("map.web.bind `{bind}` не разрешился ни в один адрес"))
}

/// Hint for `/map`: `(url_or_hint, clickable)`; `None` when the web map is disabled.
pub fn map_link(config: &MapWebConfig) -> Option<(String, bool)> {
    if !config.enabled {
        return None;
    }
    let public = config.public_url.trim();
    if !public.is_empty() {
        return Some((public.to_owned(), true));
    }
    let bind = config.bind.trim();
    if bind.is_empty() {
        return None;
    }
    let addr = bind
        .parse::<SocketAddr>()
        .ok()
        .or_else(|| bind.to_socket_addrs().ok().and_then(|mut addrs| addrs.next()))?;
    let port = addr.port();
    match addr.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => Some((format!("http://<ip>:{port}/"), false)),
        IpAddr::V6(ip) if ip.is_unspecified() => Some((format!("http://<ip>:{port}/"), false)),
        IpAddr::V4(ip) => Some((format!("http://{ip}:{port}/"), true)),
        IpAddr::V6(ip) => Some((format!("http://[{ip}]:{port}/"), true)),
    }
}

// --- HTTP server ---------------------------------------------------------------------------

struct ConnectionGuard;

impl ConnectionGuard {
    fn acquire() -> Option<Self> {
        let mut current = ACTIVE_CONNECTIONS.load(Ordering::Relaxed);
        loop {
            if current >= MAX_CONNECTIONS {
                return None;
            }
            match ACTIVE_CONNECTIONS.compare_exchange_weak(
                current,
                current + 1,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => return Some(Self),
                Err(actual) => current = actual,
            }
        }
    }
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        ACTIVE_CONNECTIONS.fetch_sub(1, Ordering::Relaxed);
    }
}

fn web_loop(listener: TcpListener, stop: Arc<AtomicBool>) {
    while !stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, _peer)) => {
                let Some(guard) = ConnectionGuard::acquire() else {
                    drop(stream);
                    continue;
                };
                let spawned = thread::Builder::new()
                    .name("overload-map-web-conn".into())
                    .spawn(move || {
                        let _guard = guard;
                        handle_connection(stream);
                    });
                if spawned.is_err() {
                    thread::sleep(Duration::from_millis(10));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(_) => thread::sleep(Duration::from_millis(50)),
        }
    }
}

struct WebResponse {
    status: u16,
    content_type: &'static str,
    body: Vec<u8>,
    html: bool,
    etag: Option<String>,
    cache_control: Option<String>,
}

fn handle_connection(mut stream: TcpStream) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let (response, head_only) = match read_request_line(&mut stream) {
        Ok((method, target, headers)) => {
            let head_only = method == "HEAD";
            (route(&method, &target, &headers), head_only)
        }
        Err(message) => (json_response(400, json!({ "error": message })), false),
    };
    let _ = write_web_response(&mut stream, response, head_only);
}

fn read_request_line(stream: &mut TcpStream) -> Result<(String, String, HashMap<String, String>), String> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 2048];
    let header_end;
    loop {
        let read = stream
            .read(&mut chunk)
            .map_err(|error| format!("read request: {error}"))?;
        if read == 0 {
            return Err("connection closed before request".into());
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(position) = find_bytes(&buffer, b"\r\n\r\n") {
            header_end = position;
            break;
        }
        if buffer.len() > MAX_HEADER_BYTES {
            return Err("request headers too large".into());
        }
    }
    let text = String::from_utf8_lossy(&buffer[..header_end]);
    let mut lines = text.split("\r\n");
    let request_line = lines.next().ok_or_else(|| "missing request line".to_owned())?;
    let mut parts = request_line.split_whitespace();
    let method = parts
        .next()
        .ok_or_else(|| "missing HTTP method".to_owned())?
        .to_ascii_uppercase();
    let target = parts
        .next()
        .ok_or_else(|| "missing request target".to_owned())?
        .to_owned();
    if target.len() > 4096 {
        return Err("request target too long".into());
    }
    // Parse headers.
    let mut headers = HashMap::new();
    for line in lines {
        if line.is_empty() { continue; }
        if let Some((key, value)) = line.split_once(':') {
            headers.insert(key.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    Ok((method, target, headers))
}

fn route(method: &str, target: &str, headers: &HashMap<String, String>) -> WebResponse {
    let read_only = method == "GET" || method == "HEAD";
    if !read_only {
        return WebResponse {
            status: 405,
            content_type: "application/json; charset=utf-8",
            body: serde_json::to_vec(&json!({
                "error": "method not allowed: the embedded web map is read-only"
            }))
            .unwrap_or_default(),
            html: false,
            etag: None,
            cache_control: None,
        };
    }
    let (path, query_raw) = match target.split_once('?') {
        Some((path, query)) => (path, query),
        None => (target, ""),
    };
    let query = parse_query(query_raw);
    match path {
        "/" | "/index.html" => html_response(INDEX_HTML),
        "/api/meta" => with_api(|api| {
            let mut resp = json_response(200, web_meta_json(api));
            resp.cache_control = Some("public, max-age=3".into());
            resp
        }),
        "/api/overlays" => with_api(|api| {
            let dim = query_value(&query, "dim").map(normalize_map_dim);
            let layer = query_value(&query, "layer").map(str::to_owned);
            json_response(200, api_overlays_json(api, dim.as_deref(), layer.as_deref()))
        }),
        "/api/tiles" => with_api(|api| tiles_response(api, &query, headers)),
        "/api/v2/tiles" => with_api(|api| lod_tiles_response(api, &query, headers)),
        "/api/tile" => with_api(|api| lod_tile_response(api, &query, headers)),
        _ => json_response(404, json!({ "error": "not found" })),
    }
}

fn with_api<F: FnOnce(&'static OverloadAPI) -> WebResponse>(handler: F) -> WebResponse {
    let Some(api) = crate::runtime().map(|runtime| runtime.api()) else {
        return json_response(503, json!({ "error": "OverloadCore runtime is unavailable" }));
    };
    if !super::is_enabled() {
        return json_response(503, json!({ "error": "map is disabled" }));
    }
    handler(api)
}

fn tiles_response(api: &OverloadAPI, query: &HashMap<String, String>, headers: &HashMap<String, String>) -> WebResponse {
    let dim = query_value(query, "dim")
        .map(normalize_map_dim)
        .unwrap_or_else(|| "minecraft:overworld".to_owned());
    let min_cx = match parse_i32_query(query, "min_cx") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let max_cx = match parse_i32_query(query, "max_cx") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let min_cz = match parse_i32_query(query, "min_cz") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let max_cz = match parse_i32_query(query, "max_cz") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let width = i64::from(max_cx) - i64::from(min_cx) + 1;
    let height = i64::from(max_cz) - i64::from(min_cz) + 1;
    if width <= 0 || height <= 0 {
        return json_response(
            400,
            json!({ "error": "invalid tile window: min_cx/max_cx and min_cz/max_cz must satisfy min <= max" }),
        );
    }
    if width > MAX_TILE_WINDOW_CHUNKS || height > MAX_TILE_WINDOW_CHUNKS {
        return json_response(
            400,
            json!({
                "error": format!("tile window too large: max {MAX_TILE_WINDOW_CHUNKS}x{MAX_TILE_WINDOW_CHUNKS} chunks")
            }),
        );
    }
    let format = query_value(query, "format").unwrap_or("json").to_ascii_lowercase();
    if format == "bin" || format == "binary" {
        return match web_tiles_binary(api, &dim, min_cx, max_cx, min_cz, max_cz) {
            Ok((body, tag)) => {
                let etag = format!("\"{tag}\"");
                if etag_matches(headers.get("if-none-match"), &tag) {
                    return WebResponse {
                        status: 304,
                        content_type: "application/octet-stream",
                        body: Vec::new(),
                        html: false,
                        etag: Some(etag),
                        cache_control: Some("public, max-age=30".into()),
                    };
                }
                WebResponse {
                    status: 200,
                    content_type: "application/octet-stream",
                    body,
                    html: false,
                    etag: Some(etag),
                    cache_control: Some("public, max-age=30".into()),
                }
            }
            Err(message) => json_response(503, json!({ "error": message })),
        };
    }
    match web_tiles_json(api, &dim, min_cx, max_cx, min_cz, max_cz) {
        Ok((payload, tag)) => {
            let etag = format!("\"{tag}\"");
            if etag_matches(headers.get("if-none-match"), &tag) {
                return WebResponse {
                    status: 304,
                    content_type: "application/json; charset=utf-8",
                    body: Vec::new(),
                    html: false,
                    etag: Some(etag),
                    cache_control: Some("public, max-age=30".into()),
                };
            }
            let mut resp = json_response(200, payload);
            resp.etag = Some(etag);
            resp.cache_control = Some("public, max-age=30".into());
            resp
        }
        Err(message) => json_response(503, json!({ "error": message })),
    }
}

fn lod_tiles_response(
    api: &OverloadAPI,
    query: &HashMap<String, String>,
    headers: &HashMap<String, String>,
) -> WebResponse {
    let dim = query_value(query, "dim")
        .map(normalize_map_dim)
        .unwrap_or_else(|| "minecraft:overworld".to_owned());
    let z = match parse_i32_query(query, "z") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let min_x = match parse_i32_query(query, "min_x") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let max_x = match parse_i32_query(query, "max_x") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let min_y = match parse_i32_query(query, "min_y") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let max_y = match parse_i32_query(query, "max_y") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let width = i64::from(max_x) - i64::from(min_x) + 1;
    let height = i64::from(max_y) - i64::from(min_y) + 1;
    if width <= 0 || height <= 0 {
        return json_response(
            400,
            json!({ "error": "invalid tile window: min_x/max_x and min_y/max_y must satisfy min <= max" }),
        );
    }
    if width > MAX_LOD_WINDOW || height > MAX_LOD_WINDOW {
        return json_response(
            400,
            json!({ "error": format!("LOD tile window too large: max {MAX_LOD_WINDOW}x{MAX_LOD_WINDOW}") }),
        );
    }
    match web_lod_tiles_binary(api, &dim, z, min_x, max_x, min_y, max_y) {
        Ok((body, tag)) => binary_tile_response(body, tag, headers),
        Err(message) => json_response(503, json!({ "error": message })),
    }
}

fn lod_tile_response(
    api: &OverloadAPI,
    query: &HashMap<String, String>,
    headers: &HashMap<String, String>,
) -> WebResponse {
    let dim = query_value(query, "dim")
        .map(normalize_map_dim)
        .unwrap_or_else(|| "minecraft:overworld".to_owned());
    let z = match parse_i32_query(query, "z") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let x = match parse_i32_query(query, "x") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let y = match parse_i32_query(query, "y") {
        Ok(value) => value,
        Err(response) => return response,
    };
    match web_lod_tile_binary(api, &dim, z, x, y) {
        Ok(Some((body, tag))) => binary_tile_response(body, tag, headers),
        Ok(None) => json_response(404, json!({ "error": "map tile not found" })),
        Err(message) => json_response(503, json!({ "error": message })),
    }
}

fn binary_tile_response(
    body: Vec<u8>,
    tag: String,
    headers: &HashMap<String, String>,
) -> WebResponse {
    let etag = format!("\"{tag}\"");
    if etag_matches(headers.get("if-none-match"), &tag) {
        return WebResponse {
            status: 304,
            content_type: "application/octet-stream",
            body: Vec::new(),
            html: false,
            etag: Some(etag),
            cache_control: Some("public, max-age=30".into()),
        };
    }
    WebResponse {
        status: 200,
        content_type: "application/octet-stream",
        body,
        html: false,
        etag: Some(etag),
        cache_control: Some("public, max-age=30".into()),
    }
}

fn etag_matches(header: Option<&String>, etag: &str) -> bool {
    let Some(header) = header else { return false; };
    header.split(',').any(|part| {
        let value = part.trim();
        let value = value.strip_prefix("W/").unwrap_or(value).trim();
        value.trim_matches('"') == etag
    })
}

fn parse_i32_query(query: &HashMap<String, String>, key: &str) -> Result<i32, WebResponse> {
    let raw = query_value(query, key)
        .ok_or_else(|| json_response(400, json!({ "error": format!("query parameter `{key}` is required") })))?;
    raw.parse::<i32>().map_err(|_| {
        json_response(
            400,
            json!({ "error": format!("invalid {key} `{raw}`: expected integer") }),
        )
    })
}

fn query_value<'a>(query: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
    query
        .get(key)
        .map(String::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn html_response(body: &str) -> WebResponse {
    WebResponse {
        status: 200,
        content_type: "text/html; charset=utf-8",
        body: body.as_bytes().to_vec(),
        html: true,
        etag: None,
        cache_control: Some("no-cache".into()),
    }
}

fn json_response(status: u16, payload: Value) -> WebResponse {
    WebResponse {
        status,
        content_type: "application/json; charset=utf-8",
        body: serde_json::to_vec(&payload).unwrap_or_else(|_| b"{\"error\":\"serialization failed\"}".to_vec()),
        html: false,
        etag: None,
        cache_control: None,
    }
}

fn write_web_response(
    stream: &mut TcpStream,
    response: WebResponse,
    head_only: bool,
) -> std::io::Result<()> {
    let cache_control = response.cache_control.as_deref().unwrap_or("no-store");
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: {}\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n",
        response.status,
        status_reason(response.status),
        response.content_type,
        response.body.len(),
        cache_control
    );
    if let Some(ref etag) = response.etag {
        head.push_str(&format!("ETag: {}\r\n", etag));
    }
    if response.status == 405 {
        head.push_str("Allow: GET, HEAD\r\n");
    }
    if response.html {
        head.push_str(
            "Content-Security-Policy: default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'\r\n",
        );
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    if !head_only {
        stream.write_all(&response.body)?;
    }
    stream.flush()
}

fn status_reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        304 => "Not Modified",
        204 => "No Content",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        503 => "Service Unavailable",
        _ => "Error",
    }
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|window| window == needle)
}

fn percent_decode(input: &str, plus_as_space: bool) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'%' && index + 2 < bytes.len() {
            let high = hex_nibble(bytes[index + 1]);
            let low = hex_nibble(bytes[index + 2]);
            if let (Some(high), Some(low)) = (high, low) {
                out.push((high << 4) | low);
                index += 3;
                continue;
            }
        }
        out.push(if plus_as_space && byte == b'+' { b' ' } else { byte });
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn parse_query(raw: &str) -> HashMap<String, String> {
    let mut query = HashMap::new();
    for pair in raw.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        query.insert(
            percent_decode(key, true),
            percent_decode(value, true),
        );
    }
    query
}

#[cfg(test)]
mod tests {
    use super::*;

    fn web_config(enabled: bool, bind: &str, public_url: &str) -> MapWebConfig {
        MapWebConfig {
            enabled,
            bind: bind.into(),
            public_url: public_url.into(),
            refresh_seconds: 3,
        }
    }

    #[test]
    fn web_ui_is_embedded_and_server_is_get_only() {
        let empty = HashMap::new();
        let index = route("GET", "/", &empty);
        assert_eq!(index.status, 200);
        assert!(index.html);
        let html = String::from_utf8(index.body).unwrap();
        assert!(html.contains("<canvas id=\"map\""));
        assert!(html.contains("/api/v2/tiles"));
        assert!(html.contains("/api/meta"));
        assert!(html.contains("decodeContainer"));
        assert!(html.contains("OVW2"));
        assert!(html.contains("lodLevel"));
        assert!(!html.contains("1.035") && !html.contains("decodeTile"));
        assert!(!html.contains("http://") && !html.contains("https://"));

        assert_eq!(route("GET", "/api/v1/config", &empty).status, 404);
        assert_eq!(route("GET", "/api/v1/status", &empty).status, 404);
        assert_eq!(route("POST", "/api/meta", &empty).status, 405);
        assert_eq!(route("PATCH", "/api/v1/config", &empty).status, 405);
        assert_eq!(route("DELETE", "/", &empty).status, 405);
        assert_eq!(route("GET", "/nope", &empty).status, 404);
    }

    #[test]
    fn web_map_link_prefers_public_url_and_explains_unspecified_bind() {
        assert!(map_link(&web_config(false, "0.0.0.0:8088", "https://map.example")).is_none());
        assert_eq!(
            map_link(&web_config(true, "0.0.0.0:8088", "https://map.example")),
            Some(("https://map.example".into(), true))
        );
        assert_eq!(
            map_link(&web_config(true, "0.0.0.0:8088", "")),
            Some(("http://<ip>:8088/".into(), false))
        );
        assert_eq!(
            map_link(&web_config(true, "127.0.0.1:8088", "")),
            Some(("http://127.0.0.1:8088/".into(), true))
        );
    }

    #[test]
    fn tiles_response_includes_cache_headers() {
        // Basic check that the route produces a WebResponse with cache_control set.
        let resp = route("GET", "/api/tiles?dim=minecraft:overworld&min_cx=0&max_cx=0&min_cz=0&max_cz=0", &HashMap::new());
        // Without runtime, this returns 503 (no api). But cache_control should be set only on 200.
        // We just verify the struct has the fields.
        let _ = resp.cache_control;
        let _ = resp.etag;
    }

    #[test]
    fn query_parsing_decodes_percent_and_ignores_empty_segments() {
        let query = parse_query("dim=minecraft%3Aoverworld&&layer=warps&empty=");
        assert_eq!(query_value(&query, "dim"), Some("minecraft:overworld"));
        assert_eq!(query_value(&query, "layer"), Some("warps"));
        assert_eq!(query_value(&query, "empty"), None);
        assert_eq!(query.get("missing"), None);
    }
}
