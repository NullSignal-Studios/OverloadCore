//! `ai_api`: local loopback-only HTTP/1.1 Control Plane for AI agents with bearer tokens and
//! granular scopes, plus a server-thread task queue for operations that need `ServerHost`.
//!
//! The HTTP thread (`overload-ai-api`) only uses `std::net::TcpListener`, `serde_json` and the
//! in-memory task queue / runtime config snapshot; every host-bound operation (status, config
//! PATCH, plugin tools) is executed on the server thread in `on_tick`.

use std::{
    collections::{HashMap, VecDeque},
    io::{Read, Write},
    net::{TcpListener, TcpStream, ToSocketAddrs},
    sync::{
        Arc, LazyLock, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use mod_api::{ServerHost, Text};
use serde_json::{Map, Value, json};

use crate::{
    api::{
        EconomyError, OverloadAPI, StorageError,
        storage::{AuctionListing, CoFilter, CoLogRow, EcoTransactionRow, uuid_key},
    },
    core::{
        auth::{Actor, Target, trusted_core_actor},
        config::{AiApiConfig, AiApiTokenConfig, OverloadConfig},
        module::OverloadModule,
    },
    modules::{display, economy, protect},
};

const API_PREFIX: &str = "/api/v1";
const SCOPE_READ: &str = "read";
const SCOPE_INVESTIGATE: &str = "investigate";
const SCOPE_CONFIG: &str = "config";
const SCOPE_ACTIONS: &str = "actions";
// explicit scopes (backward-compatible with legacy scopes above)
const SCOPE_READ_STATUS: &str = "read:status";
const SCOPE_READ_MAP: &str = "read:map";
const SCOPE_ADMIN_MODERATE: &str = "admin:moderate";
const SCOPE_ADMIN_OVERRIDE: &str = "admin:override";
const DEFAULT_QUERY_LIMIT: u32 = 50;
const MAX_BODY_BYTES: usize = 1024 * 1024;

#[derive(Debug)]
enum ApiError {
    BadRequest(String),
    Unauthorized(String),
    Forbidden(String),
    NotFound(String),
    MethodNotAllowed(String),
    Conflict(String),
    Internal(String),
    Unavailable(String),
    RateLimited(String),
}

impl ApiError {
    fn status(&self) -> u16 {
        match self {
            Self::BadRequest(_) => 400,
            Self::Unauthorized(_) => 401,
            Self::Forbidden(_) => 403,
            Self::NotFound(_) => 404,
            Self::MethodNotAllowed(_) => 405,
            Self::Conflict(_) => 409,
            Self::Internal(_) => 500,
            Self::Unavailable(_) => 503,
            Self::RateLimited(_) => 429,
        }
    }

    fn message(&self) -> &str {
        match self {
            Self::BadRequest(message)
            | Self::Unauthorized(message)
            | Self::Forbidden(message)
            | Self::NotFound(message)
            | Self::MethodNotAllowed(message)
            | Self::Conflict(message)
            | Self::Internal(message)
            | Self::Unavailable(message)
            | Self::RateLimited(message) => message,
        }
    }
}

fn api_err(status: u16, message: impl Into<String>) -> HttpResponse {
    let message = message.into();
    let _ = status;
    HttpResponse {
        status,
        body: json!({ "error": message }),
    }
}

fn from_result(result: Result<Value, ApiError>) -> HttpResponse {
    match result {
        Ok(body) => HttpResponse { status: 200, body },
        Err(error) => HttpResponse {
            status: error.status(),
            body: json!({ "error": error.message() }),
        },
    }
}

fn storage_error(error: StorageError) -> ApiError {
    ApiError::Internal(format!("storage error: {error}"))
}

fn economy_error(error: EconomyError) -> ApiError {
    match error {
        EconomyError::Forbidden => ApiError::Forbidden("forbidden".into()),
        EconomyError::InvalidAmount => ApiError::BadRequest("amount must be positive".into()),
        EconomyError::SameAccount => ApiError::BadRequest("source and target are the same".into()),
        EconomyError::InsufficientFunds => ApiError::Conflict("insufficient funds".into()),
        EconomyError::Overflow => ApiError::BadRequest("balance overflow".into()),
        EconomyError::Storage(message) => ApiError::Internal(format!("storage error: {message}")),
    }
}

struct HttpResponse {
    status: u16,
    body: Value,
}

// --- server-thread task queue and HTTP worker state ----------------------------------------

enum TaskKind {
    Status,
    ConfigPatch {
        patch: Value,
        token_name: String,
    },
    Tool {
        tool: String,
        args: Value,
        token_name: String,
    },
}

struct HostTask {
    kind: TaskKind,
    reply: SyncSender<Result<Value, ApiError>>,
    cancelled: Arc<AtomicBool>,
}

static TASKS: LazyLock<Mutex<VecDeque<HostTask>>> = LazyLock::new(|| Mutex::new(VecDeque::new()));

struct ApiState {
    stop: Option<Arc<AtomicBool>>,
    worker: Option<JoinHandle<()>>,
    started_at: Instant,
    bound_addr: Option<String>,
}

impl Default for ApiState {
    fn default() -> Self {
        Self {
            stop: None,
            worker: None,
            started_at: Instant::now(),
            bound_addr: None,
        }
    }
}

static ALLOW_LEGACY_ACTIONS_OVERRIDE: AtomicBool = AtomicBool::new(true);

pub fn set_allow_legacy_actions_override(value: bool) {
    ALLOW_LEGACY_ACTIONS_OVERRIDE.store(value, Ordering::Relaxed);
}

static AI_STATE: LazyLock<Mutex<ApiState>> = LazyLock::new(|| Mutex::new(ApiState::default()));

fn ai_state() -> MutexGuard<'static, ApiState> {
    AI_STATE.lock().unwrap_or_else(|error| error.into_inner())
}

// runtime token state (revoked/rotated) and rate limits.
#[derive(Default)]
struct TokenRuntime {
    revoked: std::collections::HashSet<String>,
    rotated: std::collections::HashMap<String, String>,
    rate: std::collections::HashMap<String, (Instant, u64)>,
}

static TOKEN_RUNTIME: LazyLock<Mutex<TokenRuntime>> =
    LazyLock::new(|| Mutex::new(TokenRuntime::default()));

fn token_runtime() -> MutexGuard<'static, TokenRuntime> {
    TOKEN_RUNTIME.lock().unwrap_or_else(|e| e.into_inner())
}

fn queue_task(kind: TaskKind) -> Result<Value, ApiError> {
    let (reply, wait) = mpsc::sync_channel(1);
    let cancelled = Arc::new(AtomicBool::new(false));
    {
        let mut tasks = TASKS.lock().unwrap_or_else(|error| error.into_inner());
        if tasks.len() >= 64 {
            return Err(ApiError::Unavailable("too many pending API tasks".into()));
        }
        tasks.push_back(HostTask {
            kind,
            reply,
            cancelled: cancelled.clone(),
        });
    }
    match wait.recv_timeout(Duration::from_secs(3)) {
        Ok(result) => result,
        Err(_) => {
            cancelled.store(true, Ordering::Relaxed);
            Err(ApiError::Unavailable(
                "server thread did not answer in time".into(),
            ))
        }
    }
}

fn stop_worker() {
    let (stop, worker) = {
        let mut state = ai_state();
        (state.stop.take(), state.worker.take())
    };
    if let Some(stop) = stop {
        stop.store(true, Ordering::Relaxed);
    }
    if let Some(worker) = worker {
        let _ = worker.join();
    }
    let mut state = ai_state();
    state.bound_addr = None;
}

fn fail_pending_tasks(message: &str) {
    let tasks: Vec<HostTask> = {
        let mut tasks = TASKS.lock().unwrap_or_else(|error| error.into_inner());
        tasks.drain(..).collect()
    };
    for task in tasks {
        let _ = task
            .reply
            .send(Err(ApiError::Unavailable(message.to_owned())));
    }
}

fn current_config() -> Result<OverloadConfig, ApiError> {
    crate::runtime()
        .map(|runtime| runtime.config())
        .ok_or_else(|| ApiError::Internal("OverloadCore runtime is unavailable".into()))
}

fn runtime_api() -> Result<&'static OverloadAPI, ApiError> {
    crate::runtime()
        .map(|runtime| runtime.api())
        .ok_or_else(|| ApiError::Internal("OverloadCore runtime is unavailable".into()))
}

fn resolve_loopback(bind: &str) -> Result<std::net::SocketAddr, String> {
    let bind = bind.trim();
    if bind.is_empty() {
        return Err("ai_api.bind is empty".into());
    }
    let mut chosen = None;
    let addresses = bind
        .to_socket_addrs()
        .map_err(|error| format!("invalid ai_api.bind `{bind}`: {error}"))?;
    for address in addresses {
        if !address.ip().is_loopback() {
            return Err(format!(
                "ai_api.bind `{bind}` is not loopback; the Control Plane must listen on 127.0.0.1/::1 only"
            ));
        }
        if chosen.is_none() {
            chosen = Some(address);
        }
    }
    chosen.ok_or_else(|| format!("ai_api.bind `{bind}` resolved to no addresses"))
}

// --- module -------------------------------------------------------------------------------

pub struct AiApiModule;

pub static AI_API: AiApiModule = AiApiModule;

impl OverloadModule for AiApiModule {
    fn name(&self) -> &'static str {
        "ai_api"
    }

    fn required_capabilities(&self) -> &'static [crate::core::module::Capability] {
        &[
            crate::core::module::Capability::CoreAuditWrite,
            crate::core::module::Capability::PlayersRead,
            crate::core::module::Capability::EconomyRead,
            crate::core::module::Capability::EconomyModify,
        ]
    }

    fn is_config_enabled(&self, config: &crate::core::config::OverloadConfig) -> bool {
        config.ai_api.enabled
    }

    fn on_enable(
        &self,
        _api: &OverloadAPI,
        config: &crate::core::config::OverloadConfig,
    ) -> Result<(), String> {
        stop_worker();
        fail_pending_tasks("ai_api is restarting");
        {
            let mut state = ai_state();
            state.started_at = Instant::now();
        }
        let cfg = config.ai_api.clone();
        if !cfg.enabled {
            return Ok(());
        }
        let addr = resolve_loopback(&cfg.bind)?;
        let listener = TcpListener::bind(addr).map_err(|error| format!("bind {addr}: {error}"))?;
        listener
            .set_nonblocking(true)
            .map_err(|error| format!("set_nonblocking: {error}"))?;
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        let worker = thread::Builder::new()
            .name("overload-ai-api".into())
            .spawn(move || http_loop(listener, thread_stop))
            .map_err(|error| format!("spawn overload-ai-api: {error}"))?;
        let mut state = ai_state();
        state.stop = Some(stop);
        state.worker = Some(worker);
        state.bound_addr = Some(addr.to_string());
        Ok(())
    }

    fn on_disable(&self, _api: &OverloadAPI) {
        stop_worker();
        fail_pending_tasks("ai_api is disabled");
    }

    fn on_tick(
        &self,
        host: &mut dyn ServerHost,
        api: &OverloadAPI,
        _config: &crate::core::config::OverloadConfig,
    ) {
        let tasks: Vec<HostTask> = {
            let mut tasks = TASKS.lock().unwrap_or_else(|error| error.into_inner());
            tasks.drain(..).collect()
        };
        for task in tasks {
            if task.cancelled.load(Ordering::Relaxed) {
                let _ = task.reply.send(Err(ApiError::Unavailable(
                    "task cancelled (timeout)".into(),
                )));
                continue;
            }
            let result = match task.kind {
                TaskKind::Status => handle_status(host, api),
                TaskKind::ConfigPatch { patch, token_name } => {
                    handle_config_patch(host, api, patch, &token_name)
                }
                TaskKind::Tool {
                    tool,
                    args,
                    token_name,
                } => handle_tool(host, api, &tool, args, &token_name),
            };
            let _ = task.reply.send(result);
        }
    }
}

// --- HTTP server ---------------------------------------------------------------------------

fn http_loop(listener: TcpListener, stop: Arc<AtomicBool>) {
    while !stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, _peer)) => {
                handle_connection(stream);
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

fn handle_connection(mut stream: TcpStream) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let response = match read_http_request(&mut stream) {
        Ok((method, target, headers, body)) => handle_http(&method, &target, &headers, &body),
        Err(error) => api_err(400, error),
    };
    write_http_response(&mut stream, response);
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn read_http_request(
    stream: &mut TcpStream,
) -> Result<(String, String, HashMap<String, String>, Vec<u8>), String> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end;
    loop {
        let read = stream
            .read(&mut chunk)
            .map_err(|error| format!("read request: {error}"))?;
        if read == 0 {
            return Err("connection closed before request headers".into());
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(position) = find_bytes(&buffer, b"\r\n\r\n") {
            header_end = position;
            break;
        }
        if buffer.len() > 64 * 1024 {
            return Err("request headers too large".into());
        }
    }
    let header_text = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
    let mut lines = header_text.split("\r\n");
    let request_line = lines
        .next()
        .ok_or_else(|| "missing request line".to_owned())?;
    let mut parts = request_line.split_whitespace();
    let method = parts
        .next()
        .ok_or_else(|| "missing HTTP method".to_owned())?
        .to_ascii_uppercase();
    let target = parts
        .next()
        .ok_or_else(|| "missing request target".to_owned())?
        .to_owned();
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    let content_length = headers
        .get("content-length")
        .and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
    if content_length > MAX_BODY_BYTES {
        return Err("request body too large".into());
    }
    let body_start = header_end + 4;
    while buffer.len() < body_start + content_length {
        let read = stream
            .read(&mut chunk)
            .map_err(|error| format!("read request body: {error}"))?;
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if buffer.len() > body_start + MAX_BODY_BYTES + 4096 {
            return Err("request body too large".into());
        }
    }
    if buffer.len() < body_start + content_length {
        return Err("incomplete request body".into());
    }
    let body = buffer[body_start..body_start + content_length].to_vec();
    Ok((method, target, headers, body))
}

fn status_reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Error",
    }
}

fn write_http_response(stream: &mut TcpStream, response: HttpResponse) {
    let body = serde_json::to_vec(&response.body)
        .unwrap_or_else(|_| b"{\"error\":\"serialization failed\"}".to_vec());
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n",
        response.status,
        status_reason(response.status),
        body.len()
    );
    if response.status == 401 {
        head.push_str("WWW-Authenticate: Bearer\r\n");
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&body);
    let _ = stream.flush();
}

fn percent_decode(input: &str, plus_as_space: bool) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    let hex = |byte: u8| -> Option<u8> {
        match byte {
            b'0'..=b'9' => Some(byte - b'0'),
            b'a'..=b'f' => Some(byte - b'a' + 10),
            b'A'..=b'F' => Some(byte - b'A' + 10),
            _ => None,
        }
    };
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(high), Some(low)) = (hex(bytes[index + 1]), hex(bytes[index + 2])) {
                out.push(high * 16 + low);
                index += 3;
                continue;
            }
        }
        if plus_as_space && bytes[index] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[index]);
        }
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_query(raw: &str) -> HashMap<String, String> {
    let mut query = HashMap::new();
    for pair in raw.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        query.insert(percent_decode(key, true), percent_decode(value, true));
    }
    query
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_backward_compat() {
        let mut t = AiApiTokenConfig::default();
        t.scopes = vec!["read".into()];
        assert!(token_has_scope(&t, SCOPE_READ_STATUS));
        assert!(token_has_scope(&t, SCOPE_READ_MAP));
        t.scopes = vec!["actions".into()];
        assert!(token_has_scope(&t, SCOPE_ADMIN_MODERATE));
        t.scopes = vec!["read".into(), "actions".into()];
        assert!(!token_has_scope(&t, SCOPE_ADMIN_OVERRIDE));
    }

    #[test]
    fn explicit_override() {
        let mut t = AiApiTokenConfig::default();
        t.scopes = vec![SCOPE_ADMIN_OVERRIDE.into()];
        assert!(token_has_scope(&t, SCOPE_ADMIN_OVERRIDE));
    }

    #[test]
    fn generate_token_length_and_entropy() {
        let a = generate_token();
        let b = generate_token();
        assert_eq!(a.len(), 32);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }

    #[test]
    fn legacy_actions_does_not_grant_override() {
        let mut t = AiApiTokenConfig::default();
        t.scopes = vec!["actions".into()];
        assert!(token_has_scope(&t, SCOPE_ADMIN_MODERATE));
        assert!(!token_has_scope(&t, SCOPE_ADMIN_OVERRIDE));
    }

    #[test]
    fn classify_log_events_is_immediate() {
        let old = OverloadConfig::default();
        let mut new = old.clone();
        new.log_events = false;
        let (affected, pending) = classify_patch(&old, &new, vec!["log_events".into()]);
        assert!(affected.is_empty());
        assert!(pending.is_empty());
    }

    #[test]
    fn classify_map_tile_storage_is_restart() {
        let old = OverloadConfig::default();
        let mut new = old.clone();
        new.map.tile_storage = "json".into();
        let (affected, pending) = classify_patch(&old, &new, vec!["map".into()]);
        assert!(!affected.contains(&"map"));
        assert!(pending.contains(&"map"));
    }

    #[test]
    fn classify_map_force_load_is_restart() {
        let old = OverloadConfig::default();
        let mut new = old.clone();
        new.map.backfill.force_load_enabled = true;
        let (affected, pending) = classify_patch(&old, &new, vec!["map".into()]);
        assert!(pending.contains(&"map"));
    }

    #[test]
    fn classify_perms_bootstrap_is_restart() {
        let old = OverloadConfig::default();
        let mut new = old.clone();
        new.perms.bootstrap_admins = vec!["alice".into()];
        let (affected, pending) = classify_patch(&old, &new, vec!["perms".into()]);
        assert!(pending.contains(&"perms"));
    }

    #[test]
    fn classify_normal_section_is_reload() {
        let old = OverloadConfig::default();
        let mut new = old.clone();
        new.display.update_interval_ms = 2000;
        let (affected, pending) = classify_patch(&old, &new, vec!["display".into()]);
        assert!(affected.contains(&"display"));
        assert!(pending.is_empty());
    }

    #[test]
    fn classify_repeated_no_change_still_classified() {
        let old = OverloadConfig::default();
        let new = old.clone();
        let (affected, pending) = classify_patch(&old, &new, vec!["display".into()]);
        assert!(affected.contains(&"display"));
    }

    #[test]
    fn ai_api_trusted_audit_path_writes_record() {
        let api = OverloadAPI::new();
        let dir = std::env::temp_dir().join("overload_ai_api_audit_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        api.init_storage(&dir).unwrap();
        let kind = "ai_api_config_patch";
        let player = Some("token-audit");
        let detail = "source=ai_api sections=display";
        api.audit_core(kind, player, detail);
        let entries = api.storage_service().unwrap().recent_audit(10).unwrap();
        let entry = entries
            .iter()
            .find(|e| e.kind == kind)
            .expect("audit record");
        assert_eq!(entry.player.as_deref(), player);
        assert_eq!(entry.detail, detail);
    }

    #[test]
    fn ai_api_trusted_audit_path_preserves_tool_attribution() {
        let api = OverloadAPI::new();
        let dir = std::env::temp_dir().join("overload_ai_api_audit_tool_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        api.init_storage(&dir).unwrap();
        let kind = "ai_api_tool";
        let player = Some("token-tool");
        let detail = "source=ai_api tool=display_reload args={} override=false";
        api.audit_core(kind, player, detail);
        let entries = api.storage_service().unwrap().recent_audit(10).unwrap();
        let entry = entries
            .iter()
            .find(|e| e.kind == kind)
            .expect("audit record");
        assert_eq!(entry.player.as_deref(), player);
        assert_eq!(entry.detail, detail);
    }

    #[test]
    fn ai_api_does_not_call_storage_audit_directly() {
        let source = include_str!("mod.rs");
        assert!(!source.contains("db.audit("));
        assert!(source.contains("api.audit_core("));
    }
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in left.iter().zip(right) {
        diff |= a ^ b;
    }
    diff == 0
}

fn revoke_token(name: &str) {
    let mut rt = token_runtime();
    rt.revoked.insert(name.to_owned());
}

fn generate_token() -> String {
    let mut bytes = [0u8; 16];
    if getrandom::getrandom(&mut bytes).is_err() {
        // Fallback should never happen; keep deterministic-ish but never panic the server thread.
        for (i, b) in bytes.iter_mut().enumerate() {
            *b = (i as u8).wrapping_add(0x5a);
        }
    }
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

fn rotate_token(name: &str) -> String {
    let new = generate_token();
    let mut rt = token_runtime();
    rt.rotated.insert(name.to_owned(), new.clone());
    new
}

fn find_token<'a>(config: &'a AiApiConfig, raw: &str) -> Option<&'a AiApiTokenConfig> {
    if raw.is_empty() {
        return None;
    }
    let rt = token_runtime();
    let mut found = None;
    for token in &config.tokens {
        if token.revoked {
            continue;
        }
        if rt.revoked.contains(&token.name) {
            continue;
        }
        // rotated token overrides config token
        let effective = rt
            .rotated
            .get(&token.name)
            .map(|s| s.as_str())
            .unwrap_or(&token.token);
        if !effective.is_empty() && constant_time_eq(effective.as_bytes(), raw.as_bytes()) {
            found = Some(token);
        }
    }
    found
}

fn token_has_scope(token: &AiApiTokenConfig, scope: &str) -> bool {
    if token
        .scopes
        .iter()
        .any(|g| g.trim().eq_ignore_ascii_case(scope) || g.trim() == "*")
    {
        return true;
    }
    // legacy mapping
    match scope {
        SCOPE_READ_STATUS | SCOPE_READ_MAP => token.scopes.iter().any(|g| {
            g.trim().eq_ignore_ascii_case(SCOPE_READ) || g.trim().eq_ignore_ascii_case("read")
        }),
        SCOPE_ADMIN_MODERATE => {
            if ALLOW_LEGACY_ACTIONS_OVERRIDE.load(Ordering::Relaxed) {
                token.scopes.iter().any(|g| {
                    g.trim().eq_ignore_ascii_case(SCOPE_ACTIONS)
                        || g.trim().eq_ignore_ascii_case("actions")
                })
            } else {
                false
            }
        }
        SCOPE_ADMIN_OVERRIDE => token
            .scopes
            .iter()
            .any(|g| g.trim().eq_ignore_ascii_case(SCOPE_ADMIN_OVERRIDE)),
        _ => false,
    }
}

fn require_scope(token: &AiApiTokenConfig, scope: &str) -> Result<(), ApiError> {
    let cfg = current_config()
        .map(|c| c.ai_api.clone())
        .unwrap_or_default();
    if cfg.security_mode.eq_ignore_ascii_case("relaxed") || !cfg.enforce_scopes {
        return Ok(());
    }
    if token_has_scope(token, scope) {
        Ok(())
    } else {
        Err(ApiError::Forbidden(format!(
            "token `{}` lacks required scope `{scope}`",
            token.name
        )))
    }
}

fn check_rate_limit(token_name: &str, limit: u64) -> bool {
    let cfg = current_config()
        .map(|c| c.ai_api.clone())
        .unwrap_or_default();
    if cfg.security_mode.eq_ignore_ascii_case("relaxed") || !cfg.rate_limit_enabled {
        return true;
    }
    let limit = if limit == 0 { 60 } else { limit };
    let mut rt = token_runtime();
    let now = Instant::now();
    let entry = rt.rate.entry(token_name.to_owned()).or_insert((now, 0));
    if now.duration_since(entry.0) >= Duration::from_secs(60) {
        entry.0 = now;
        entry.1 = 0;
    }
    if entry.1 >= limit {
        return false;
    }
    entry.1 += 1;
    true
}

fn parse_bearer(headers: &HashMap<String, String>) -> Option<String> {
    let value = headers.get("authorization")?.trim();
    let (scheme, token) = value.split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then(|| token.trim().to_owned())
}

fn parse_json_body(body: &[u8], allow_empty: bool) -> Result<Value, ApiError> {
    if body.is_empty() {
        return if allow_empty {
            Ok(json!({}))
        } else {
            Err(ApiError::BadRequest("JSON body is required".into()))
        };
    }
    serde_json::from_slice(body)
        .map_err(|error| ApiError::BadRequest(format!("invalid JSON: {error}")))
}

fn handle_http(
    method: &str,
    target: &str,
    headers: &HashMap<String, String>,
    body: &[u8],
) -> HttpResponse {
    let (raw_path, raw_query) = target.split_once('?').unwrap_or((target, ""));
    let path = percent_decode(raw_path, false);
    let path = if path.len() > 1 {
        path.trim_end_matches('/').to_owned()
    } else {
        path
    };
    let query = parse_query(raw_query);
    if !path.starts_with(API_PREFIX) {
        return api_err(404, "not found");
    }
    let config = match current_config() {
        Ok(config) => config,
        Err(error) => return from_result(Err(error)),
    };
    let Some(raw_token) = parse_bearer(headers) else {
        return api_err(401, "missing bearer token");
    };
    let Some(token) = find_token(&config.ai_api, &raw_token) else {
        return api_err(401, "invalid bearer token");
    };
    let limit = if token.rate_limit_per_minute == 0 {
        config.ai_api.max_limit as u64
    } else {
        token.rate_limit_per_minute
    };
    if !check_rate_limit(&token.name, limit) {
        return from_result(Err(ApiError::RateLimited(format!(
            "rate limit exceeded for token `{}`",
            token.name
        ))));
    }
    let result = route_request(method, &path, &query, body, &config, token);
    from_result(result)
}

fn route_request(
    method: &str,
    path: &str,
    query: &HashMap<String, String>,
    body: &[u8],
    config: &crate::core::config::OverloadConfig,
    token: &AiApiTokenConfig,
) -> Result<Value, ApiError> {
    // token rotation / revocation (requires config scope).
    if method == "POST" {
        if let Some(rest) = path.strip_prefix("/api/v1/tokens/") {
            let parts: Vec<&str> = rest.split('/').collect();
            if parts.len() == 2 {
                require_scope(token, SCOPE_CONFIG)?;
                let name = parts[0];
                if name.is_empty() {
                    return Err(ApiError::BadRequest("token name required".into()));
                }
                match parts[1] {
                    "revoke" => {
                        revoke_token(name);
                        if let Ok(api) = runtime_api() {
                            api.audit_core("admin_action", Some(&token.name), &format!(
                                "actor={} origin=ai_api command=token_revoke target={} override=false",
                                token.name, name
                            ));
                        }
                        return Ok(json!({"revoked": name}));
                    }
                    "rotate" => {
                        let new = rotate_token(name);
                        if let Ok(api) = runtime_api() {
                            api.audit_core("admin_action", Some(&token.name), &format!(
                                "actor={} origin=ai_api command=token_rotate target={} override=false",
                                token.name, name
                            ));
                        }
                        return Ok(json!({"token": new, "note": "shown once"}));
                    }
                    _ => {}
                }
            }
        }
    }
    match (method, path) {
        ("GET", "/api/v1/schema") => {
            require_scope(token, SCOPE_READ)?;
            Ok(schema_json())
        }
        ("GET", "/api/v1/config") => {
            require_scope(token, SCOPE_READ)?;
            Ok(masked_config_json(config))
        }
        ("GET", "/api/v1/status") => {
            require_scope(token, SCOPE_READ)?;
            queue_task(TaskKind::Status)
        }
        ("PATCH", "/api/v1/config") => {
            require_scope(token, SCOPE_CONFIG)?;
            let patch = parse_json_body(body, false)?;
            if !patch.is_object() {
                return Err(ApiError::BadRequest(
                    "PATCH /api/v1/config expects a JSON object".into(),
                ));
            }
            queue_task(TaskKind::ConfigPatch {
                patch,
                token_name: token.name.clone(),
            })
        }
        ("GET", "/api/v1/logs/protect") => {
            require_scope(token, SCOPE_INVESTIGATE)?;
            logs_protect(query, config)
        }
        ("GET", "/api/v1/logs/economy") => {
            require_scope(token, SCOPE_INVESTIGATE)?;
            logs_economy(query, config)
        }
        ("GET", "/api/v1/auction/listings") => {
            require_scope(token, SCOPE_READ)?;
            auction_listings(query, config)
        }
        ("GET", "/api/v1/map/meta") => {
            require_scope(token, SCOPE_READ)?;
            let api = runtime_api()?;
            Ok(crate::modules::map::api_meta_json(api))
        }
        ("GET", "/api/v1/map/overlays") => {
            require_scope(token, SCOPE_READ)?;
            let api = runtime_api()?;
            let dim = query_value(query, "dim").map(normalize_map_dim);
            let layer = query_value(query, "layer").map(str::to_owned);
            Ok(crate::modules::map::api_overlays_json(
                api,
                dim.as_deref(),
                layer.as_deref(),
            ))
        }
        ("GET", "/api/v1/map/tile") => {
            require_scope(token, SCOPE_READ)?;
            map_tile_query(query)
        }
        ("GET", "/api/v1/investigate") => {
            require_scope(token, SCOPE_INVESTIGATE)?;
            investigate(query, config)
        }
        ("POST", path) if path.starts_with("/api/v1/tools/") => {
            require_scope(token, SCOPE_ACTIONS)?;
            let tool = percent_decode(&path["/api/v1/tools/".len()..], false);
            if tool.trim().is_empty() {
                return Err(ApiError::BadRequest("tool name is empty".into()));
            }
            let args = parse_json_body(body, true)?;
            if !args.is_object() {
                return Err(ApiError::BadRequest(
                    "tool arguments must be a JSON object".into(),
                ));
            }
            queue_task(TaskKind::Tool {
                tool: tool.trim().to_owned(),
                args,
                token_name: token.name.clone(),
            })
        }
        ("GET", path) if path.starts_with("/api/v1/players/") => {
            require_scope(token, SCOPE_READ)?;
            let name = percent_decode(&path["/api/v1/players/".len()..], false);
            let api = runtime_api()?;
            let Some((uuid, resolved)) = resolve_player_any(api, &name) else {
                return Err(ApiError::NotFound(format!("player not found: {name}")));
            };
            player_profile_json(api, uuid, &resolved)
        }
        _ => {
            if matches!(
                path,
                "/api/v1/schema"
                    | "/api/v1/status"
                    | "/api/v1/config"
                    | "/api/v1/logs/protect"
                    | "/api/v1/logs/economy"
                    | "/api/v1/auction/listings"
                    | "/api/v1/map/meta"
                    | "/api/v1/map/overlays"
                    | "/api/v1/map/tile"
                    | "/api/v1/investigate"
            ) || path.starts_with("/api/v1/players/")
                || path.starts_with("/api/v1/tools/")
            {
                Err(ApiError::MethodNotAllowed(format!(
                    "method {method} is not allowed for {path}"
                )))
            } else {
                Err(ApiError::NotFound(format!("unknown endpoint: {path}")))
            }
        }
    }
}

// --- config masking / schema ---------------------------------------------------------------

fn masked_config_json(config: &crate::core::config::OverloadConfig) -> Value {
    let mut value = serde_json::to_value(config).unwrap_or(Value::Null);
    if let Some(tokens) = value
        .pointer_mut("/ai_api/tokens")
        .and_then(Value::as_array_mut)
    {
        for token in tokens {
            if let Some(object) = token.as_object_mut() {
                object.insert("token".into(), Value::String("***".into()));
            }
        }
    }
    if let Some(api_key) = value
        .pointer("/chat_translate/api_key")
        .and_then(Value::as_str)
        .map(str::to_owned)
    {
        if !api_key.is_empty() {
            if let Some(slot) = value.pointer_mut("/chat_translate/api_key") {
                *slot = Value::String("***".into());
            }
        }
    }
    value
}

fn config_schema_from_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = Map::new();
            for (key, item) in map {
                out.insert(key.clone(), config_schema_from_value(item));
            }
            Value::Object(out)
        }
        Value::Array(items) => {
            let item_schema = items
                .first()
                .map(config_schema_from_value)
                .unwrap_or_else(|| json!({ "type": "any" }));
            json!({ "type": "array", "items": item_schema, "default": value })
        }
        Value::String(_) => json!({ "type": "string", "default": value }),
        Value::Bool(_) => json!({ "type": "boolean", "default": value }),
        Value::Number(number) => {
            let kind = if number.is_i64() || number.is_u64() {
                "integer"
            } else {
                "number"
            };
            json!({ "type": kind, "default": value })
        }
        Value::Null => json!({ "type": "null", "default": Value::Null }),
    }
}

fn schema_json() -> Value {
    let defaults = OverloadConfig::default();
    let default_value = serde_json::to_value(&defaults).unwrap_or(Value::Null);
    let mut config = config_schema_from_value(&default_value);
    if let Some(ai_api) = config.get_mut("ai_api").and_then(Value::as_object_mut) {
        ai_api.insert(
            "tokens".into(),
            json!({
                "type": "array",
                "secret": true,
                "read_only": true,
                "description": "Bearer tokens with scopes (read, investigate, config, actions); values are masked by GET /config and cannot be patched via the API",
                "items": {
                    "type": "object",
                    "fields": {
                        "name": { "type": "string" },
                        "token": { "type": "string", "secret": true },
                        "scopes": { "type": "array", "items": { "type": "string" } }
                    }
                }
            }),
        );
    }
    json!({
        "name": "OverloadCore Control Plane",
        "version": env!("CARGO_PKG_VERSION"),
        "locales": ["en", "ru"],
        "update_available": crate::modules::updates::update_available(),
        "api_version": "v1",
        "base_path": "/api/v1",
        "sdk": {
            "api_version": crate::api::API_VERSION,
            "entrypoint": "overload_core::sdk",
            "compatibility": "major = breaking, minor = backwards-compatible additions, patch = docs/fixes only"
        },
        "auth": {
            "type": "bearer",
            "header": "Authorization: Bearer <token>",
            "missing_or_invalid_token_status": 401,
            "missing_scope_status": 403,
            "scopes": [SCOPE_READ, SCOPE_INVESTIGATE, SCOPE_CONFIG, SCOPE_ACTIONS]
        },
        "endpoints": [
            { "method": "GET", "path": "/api/v1/schema", "scope": SCOPE_READ, "description": "Machine-readable schema of endpoints, tools and config keys" },
            { "method": "GET", "path": "/api/v1/status", "scope": SCOPE_READ, "description": "Uptime, version, enabled modules, TPS and online players" },
            { "method": "GET", "path": "/api/v1/players/<name>", "scope": SCOPE_READ, "description": "Player profile: UUID, primary group, prefix, balance, last position, homes, last login" },
            { "method": "GET", "path": "/api/v1/config", "scope": SCOPE_READ, "description": "Current config values with ai_api token secrets masked" },
            { "method": "GET", "path": "/api/v1/logs/protect", "scope": SCOPE_INVESTIGATE, "query": ["u", "since", "r", "x", "y", "z", "dim", "limit"], "description": "Query co_logs; since is 30s/10m/1h/2d/1w" },
            { "method": "GET", "path": "/api/v1/logs/economy", "scope": SCOPE_INVESTIGATE, "query": ["u", "since", "limit"], "description": "Query eco_transactions" },
            { "method": "GET", "path": "/api/v1/auction/listings", "scope": SCOPE_READ, "query": ["status", "u", "limit"], "description": "Read-only auction_listings (status active|sold|cancelled|expired|all, default active; u = seller name or uuid)" },
            { "method": "GET", "path": "/api/v1/map/meta", "scope": SCOPE_READ, "description": "2D map settings, dimensions, overlay layers (markers/regions per layer), dirty queue and rendered tile counts" },
            { "method": "GET", "path": "/api/v1/map/overlays", "scope": SCOPE_READ, "query": ["dim", "layer"], "description": "Map markers, regions and visible player positions (show_players/hide_unauthenticated/hidden respected), optionally filtered by dim and layer" },
            { "method": "GET", "path": "/api/v1/map/tile", "scope": SCOPE_READ, "query": ["dim", "cx", "cz"], "description": "2D map tile data: 16x16 RGBA colors_hex (x fastest), heights i16, version and updated_at" },
            { "method": "GET", "path": "/api/v1/investigate", "scope": SCOPE_INVESTIGATE, "query": ["u", "since", "limit"], "description": "Profile + co_logs + eco_transactions with a merged chronological timeline" },
            { "method": "PATCH", "path": "/api/v1/config", "scope": SCOPE_CONFIG, "description": "Validate a JSON section/key patch, save config.toml (ai_api tokens preserved), hot-reload modules", "body": "JSON object keyed by config sections" },
            { "method": "POST", "path": "/api/v1/tools/<tool_name>", "scope": SCOPE_ACTIONS, "description": "Invoke a plugin tool with JSON arguments" }
        ],
        "tools": {
            "perm_set_group": {
                "scope": SCOPE_ACTIONS,
                "description": "Replace a player's explicit groups with one group (implicit default remains)",
                "args": { "player": "string", "group": "string" }
            },
            "perm_set_node": {
                "scope": SCOPE_ACTIONS,
                "description": "Set a user or group permission node",
                "args": { "target_type": "user|group", "target": "string", "node": "string", "allowed": "boolean" }
            },
            "eco_give": {
                "scope": SCOPE_ACTIONS,
                "description": "Deposit currency amount (decimal units, e.g. 10.50)",
                "args": { "player": "string", "amount": "number|string" }
            },
            "eco_take": {
                "scope": SCOPE_ACTIONS,
                "description": "Withdraw currency amount (decimal units)",
                "args": { "player": "string", "amount": "number|string" }
            },
            "eco_set": {
                "scope": SCOPE_ACTIONS,
                "description": "Set absolute balance (decimal units)",
                "args": { "player": "string", "amount": "number|string" }
            },
            "protect_rollback": {
                "scope": SCOPE_ACTIONS,
                "description": "Rollback matching block changes from co_logs (marks rolled_back=1)",
                "args": { "player": "string?", "since": "string?", "radius": "integer?", "x": "integer?", "y": "integer?", "z": "integer?", "dim": "string?" }
            },
            "protect_restore": {
                "scope": SCOPE_ACTIONS,
                "description": "Restore previously rolled-back block changes (marks rolled_back=0)",
                "args": { "player": "string?", "since": "string?", "radius": "integer?", "x": "integer?", "y": "integer?", "z": "integer?", "dim": "string?" }
            },
            "player_message": {
                "scope": SCOPE_ACTIONS,
                "description": "Send a chat message to an online player",
                "args": { "player": "string", "text": "string" }
            },
            "display_reload": {
                "scope": SCOPE_ACTIONS,
                "description": "Re-read [display] from config.toml and apply Tab/sidebar/chat templates without restart",
                "args": {}
            }
        },
        "config": config,
        "config_sections": ["auth", "antibot", "antigrief", "perms", "essentials", "protect", "display", "economy", "menus", "shop", "auction", "map", "chat_filter", "chat_translate", "ai_api"],
        "web_map": {
            "enabled": defaults.map.web.enabled,
            "bind": defaults.map.web.bind,
            "loopback_default": true,
            "read_only": true,
            "independent_from_ai_api": true,
            "starts_only_when": "map.enabled = true and map.web.enabled = true",
            "endpoints": ["/", "/api/meta", "/api/overlays?dim=&layer=", "/api/tiles?dim=&min_cx=&max_cx=&min_cz=&max_cz="]
        },
        "config_notes": {
            "ai_api": "read-only via API; token values are always masked and preserved on PATCH",
            "chat_filter": "blocked_words and matching settings are returned as configured; bypass_permission is a permission node",
            "chat_translate": "api_key is masked as *** in GET /config and preserved on PATCH unless explicitly replaced",
            "map": "map_tiles and map_hidden are created lazily only when map.enabled = true; map.tile_storage supports sqlite; [map.web] is a separate read-only HTTP server (never started when map.enabled = false) and is not part of ai_api",
            "log_events": "top-level boolean"
        }
    })
}

// --- data helpers --------------------------------------------------------------------------

fn now_ts() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as i64)
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

fn format_ts(ts: i64) -> String {
    let days = ts.div_euclid(86_400);
    let secs = ts.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    )
}

fn resolve_player_any(api: &OverloadAPI, name: &str) -> Option<(u128, String)> {
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    if let Some(session) = api
        .sessions()
        .all()
        .into_iter()
        .find(|session| session.name.eq_ignore_ascii_case(name))
    {
        return Some((session.uuid, session.name));
    }
    if let Ok(Some(found)) = api.storage_service().and_then(|db| {
        db.auth_user_by_name(name)
            .map_err(|error| StorageError::new(error.to_string()))
    }) {
        return Some(found);
    }
    if name.len() == 32 {
        if let Ok(uuid) = u128::from_str_radix(name, 16) {
            if let Ok(Some(user)) = api.storage_service().and_then(|db| db.auth_user(uuid)) {
                return Some((user.uuid, user.name));
            }
        }
    }
    None
}

fn resolve_player_with_host(
    api: &OverloadAPI,
    host: &dyn ServerHost,
    name: &str,
) -> Option<(u128, String)> {
    api.resolve_player(host, name)
        .or_else(|| resolve_player_any(api, name))
}

fn player_name_any(api: &OverloadAPI, uuid: u128) -> Option<String> {
    if let Some(session) = api.sessions().get(uuid) {
        return Some(session.name);
    }
    api.storage_service()
        .ok()
        .and_then(|db| db.auth_user(uuid).ok().flatten())
        .map(|user| user.name)
}

fn position_json(position: &crate::api::LastPosition) -> Value {
    json!({
        "dimension": position.dimension,
        "x": position.x,
        "y": position.y,
        "z": position.z,
        "yaw": position.yaw,
        "pitch": position.pitch
    })
}

fn player_profile_json(api: &OverloadAPI, uuid: u128, name: &str) -> Result<Value, ApiError> {
    let db = api.storage_service().map_err(storage_error)?;
    let balance_cents = api.get_balance_unchecked(uuid);
    let last_position = db
        .last_position(uuid)
        .map_err(storage_error)?
        .map(|position| position_json(&position));
    let homes = db
        .essentials_homes(uuid)
        .map_err(storage_error)?
        .into_iter()
        .map(|home| {
            json!({
                "name": home.name,
                "dimension": home.position.dimension,
                "x": home.position.x,
                "y": home.position.y,
                "z": home.position.z,
                "yaw": home.position.yaw,
                "pitch": home.position.pitch,
                "created_at": home.created_at
            })
        })
        .collect::<Vec<_>>();
    let last_login = db.last_login(uuid, name).map_err(storage_error)?;
    let online = api.sessions().get(uuid).is_some();
    Ok(json!({
        "uuid": uuid_key(uuid),
        "name": name,
        "online": online,
        "group": api.get_primary_group(uuid),
        "prefix": api.get_prefix(uuid),
        "balance_cents": balance_cents,
        "balance": api.format_balance(balance_cents),
        "last_position": last_position,
        "homes": homes,
        "last_login": last_login,
        "last_login_iso": last_login.map(format_ts)
    }))
}

fn protect_row_json(row: &CoLogRow) -> Value {
    json!({
        "id": row.id,
        "ts": row.ts,
        "time_iso": format_ts(row.ts),
        "actor_uuid": row.actor_uuid,
        "actor_name": row.actor_name,
        "action": row.action,
        "dimension": row.dimension,
        "x": row.x,
        "y": row.y,
        "z": row.z,
        "old_data": row.old_data,
        "new_data": row.new_data,
        "rolled_back": row.rolled_back
    })
}

fn protect_summary(row: &CoLogRow) -> String {
    let change = match (&row.old_data, &row.new_data) {
        (Some(old), Some(new)) if old == new => old.clone(),
        (Some(old), Some(new)) => format!("{old} -> {new}"),
        (Some(old), None) => format!("{old} -> empty"),
        (None, Some(new)) => format!("empty -> {new}"),
        (None, None) => String::new(),
    };
    if change.is_empty() {
        format!(
            "{} {} at {} ({}, {}, {})",
            row.actor_name, row.action, row.dimension, row.x, row.y, row.z
        )
    } else {
        format!(
            "{} {} {} at {} ({}, {}, {})",
            row.actor_name, row.action, change, row.dimension, row.x, row.y, row.z
        )
    }
}

fn eco_row_json(api: &OverloadAPI, row: &EcoTransactionRow) -> Value {
    let from_name = row.from_uuid.and_then(|uuid| player_name_any(api, uuid));
    let to_name = row.to_uuid.and_then(|uuid| player_name_any(api, uuid));
    json!({
        "id": row.id,
        "ts": row.time,
        "time_iso": format_ts(row.time),
        "kind": row.kind,
        "from_uuid": row.from_uuid.map(uuid_key),
        "from_name": from_name,
        "to_uuid": row.to_uuid.map(uuid_key),
        "to_name": to_name,
        "amount_cents": row.amount_cents,
        "amount": api.format_balance(row.amount_cents),
        "reason": row.reason
    })
}

fn eco_summary(api: &OverloadAPI, row: &EcoTransactionRow) -> String {
    let amount = api.format_balance(row.amount_cents);
    let from = row.from_uuid.and_then(|uuid| player_name_any(api, uuid));
    let to = row.to_uuid.and_then(|uuid| player_name_any(api, uuid));
    let flow = match (from, to) {
        (Some(from), Some(to)) => format!("{from} -> {to}"),
        (None, Some(to)) => format!("-> {to}"),
        (Some(from), None) => format!("{from} ->"),
        (None, None) => String::new(),
    };
    if row.reason.trim().is_empty() {
        format!("{} {} {}", row.kind, amount, flow)
            .trim()
            .to_owned()
    } else {
        format!("{} {} {} ({})", row.kind, amount, flow, row.reason)
            .trim()
            .to_owned()
    }
}

fn query_value<'a>(query: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
    query
        .get(key)
        .map(String::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn parse_since(query: &HashMap<String, String>) -> Result<(u64, i64), ApiError> {
    let seconds = match query_value(query, "since") {
        Some(raw) => protect::parse_duration_secs(raw).map_err(ApiError::BadRequest)?,
        None => 3600,
    };
    let since_ts = now_ts().saturating_sub(i64::try_from(seconds).unwrap_or(i64::MAX / 2));
    Ok((seconds, since_ts))
}

fn parse_limit(
    query: &HashMap<String, String>,
    config: &crate::core::config::OverloadConfig,
) -> Result<u32, ApiError> {
    let max_limit = config.ai_api.max_limit.max(1).min(u32::MAX as usize) as u32;
    match query_value(query, "limit") {
        None => Ok(DEFAULT_QUERY_LIMIT.min(max_limit).max(1)),
        Some(raw) => {
            let parsed: u64 = raw
                .parse()
                .map_err(|_| ApiError::BadRequest(format!("invalid limit `{raw}`")))?;
            if parsed == 0 {
                return Err(ApiError::BadRequest("limit must be at least 1".into()));
            }
            Ok((parsed.min(u64::from(max_limit)) as u32).max(1))
        }
    }
}

fn parse_coords_query(
    query: &HashMap<String, String>,
) -> Result<Option<(i32, i32, i32)>, ApiError> {
    let x = query_value(query, "x");
    let y = query_value(query, "y");
    let z = query_value(query, "z");
    match (x, y, z) {
        (None, None, None) => Ok(None),
        (Some(x), Some(y), Some(z)) => {
            let parse = |raw: &str, name: &str| -> Result<i32, ApiError> {
                raw.parse::<i32>()
                    .map_err(|_| ApiError::BadRequest(format!("invalid {name} `{raw}`")))
            };
            Ok(Some((parse(x, "x")?, parse(y, "y")?, parse(z, "z")?)))
        }
        _ => Err(ApiError::BadRequest(
            "x, y and z must be provided together".into(),
        )),
    }
}

fn parse_radius_query(query: &HashMap<String, String>) -> Result<Option<i32>, ApiError> {
    match query_value(query, "r") {
        None => Ok(None),
        Some(raw) => {
            let radius: i32 = raw
                .parse()
                .map_err(|_| ApiError::BadRequest(format!("invalid radius `{raw}`")))?;
            if radius < 0 {
                return Err(ApiError::BadRequest("radius must be non-negative".into()));
            }
            Ok(Some(radius))
        }
    }
}

fn logs_protect(
    query: &HashMap<String, String>,
    config: &crate::core::config::OverloadConfig,
) -> Result<Value, ApiError> {
    let api = runtime_api()?;
    let db = api.storage_service().map_err(storage_error)?;
    let (since_secs, since_ts) = parse_since(query)?;
    let limit = parse_limit(query, config)?;
    let actor = query_value(query, "u").map(str::to_owned);
    let center = parse_coords_query(query)?;
    let dimension = query_value(query, "dim").map(str::to_owned);
    let requested_radius = parse_radius_query(query)?;
    let max_radius = config.protect.max_radius.max(1);
    let default_radius = config.protect.default_radius.clamp(1, max_radius);
    let radius = if center.is_some() {
        Some(
            requested_radius
                .unwrap_or(default_radius)
                .clamp(0, max_radius),
        )
    } else {
        None
    };
    let filter = CoFilter {
        actor,
        since_ts: Some(since_ts),
        dimension,
        center: if radius.is_some() { center } else { None },
        radius,
        actions: Vec::new(),
        rolled_back: None,
    };
    let rows = db.co_query(&filter, true, limit).map_err(storage_error)?;
    let records = rows.iter().map(protect_row_json).collect::<Vec<_>>();
    Ok(json!({
        "count": records.len(),
        "limit": limit,
        "since_seconds": since_secs,
        "records": records
    }))
}

fn logs_economy(
    query: &HashMap<String, String>,
    config: &crate::core::config::OverloadConfig,
) -> Result<Value, ApiError> {
    let api = runtime_api()?;
    let db = api.storage_service().map_err(storage_error)?;
    let (since_secs, since_ts) = parse_since(query)?;
    let limit = parse_limit(query, config)?;
    let uuid = match query_value(query, "u") {
        Some(name) => Some(
            resolve_player_any(api, name)
                .ok_or_else(|| ApiError::NotFound(format!("player not found: {name}")))?
                .0,
        ),
        None => None,
    };
    let rows = db
        .eco_transactions(uuid, since_ts, limit)
        .map_err(storage_error)?;
    let transactions = rows
        .iter()
        .map(|row| eco_row_json(api, row))
        .collect::<Vec<_>>();
    Ok(json!({
        "count": transactions.len(),
        "limit": limit,
        "since_seconds": since_secs,
        "transactions": transactions
    }))
}

fn normalize_map_dim(raw: &str) -> String {
    let dim = raw.trim().to_ascii_lowercase();
    if dim.is_empty() {
        "minecraft:overworld".into()
    } else if dim.contains(':') {
        dim
    } else {
        format!("minecraft:{dim}")
    }
}

fn map_tile_query(query: &HashMap<String, String>) -> Result<Value, ApiError> {
    let api = runtime_api()?;
    let dim_raw = query_value(query, "dim")
        .ok_or_else(|| ApiError::BadRequest("query parameter `dim` is required".into()))?;
    let dim = normalize_map_dim(dim_raw);
    let cx_raw = query_value(query, "cx")
        .ok_or_else(|| ApiError::BadRequest("query parameter `cx` is required".into()))?;
    let cz_raw = query_value(query, "cz")
        .ok_or_else(|| ApiError::BadRequest("query parameter `cz` is required".into()))?;
    let cx: i32 = cx_raw
        .parse()
        .map_err(|_| ApiError::BadRequest(format!("invalid cx `{cx_raw}`")))?;
    let cz: i32 = cz_raw
        .parse()
        .map_err(|_| ApiError::BadRequest(format!("invalid cz `{cz_raw}`")))?;
    crate::modules::map::api_tile_json(api, &dim, cx, cz).map_err(ApiError::NotFound)
}

fn auction_listing_json(api: &OverloadAPI, listing: &AuctionListing) -> Value {
    json!({
        "id": listing.id,
        "seller_uuid": uuid_key(listing.seller_uuid),
        "seller_name": listing.seller_name,
        "item_id": listing.item_id,
        "item_count": listing.item_count,
        "item_data": listing.item_data,
        "price_cents": listing.price_cents,
        "price": api.format_balance(listing.price_cents),
        "tax_cents": listing.tax_cents,
        "net_cents": listing.net_cents,
        "status": listing.status,
        "created_at": listing.created_at,
        "expires_at": listing.expires_at,
        "buyer_uuid": listing.buyer_uuid.map(uuid_key),
        "buyer_name": listing.buyer_name,
        "returned": listing.returned,
        "seller_notified": listing.seller_notified
    })
}

fn auction_listings(
    query: &HashMap<String, String>,
    config: &crate::core::config::OverloadConfig,
) -> Result<Value, ApiError> {
    let api = runtime_api()?;
    let now = now_ts();
    let limit = parse_limit(query, config)?;
    let status = match query_value(query, "status")
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        None | Some("active") => Some("active"),
        Some("all") => Some("all"),
        Some("sold") => Some("sold"),
        Some("cancelled") => Some("cancelled"),
        Some("expired") => Some("expired"),
        Some(other) => {
            return Err(ApiError::BadRequest(format!(
                "invalid status `{other}`: use active, sold, cancelled, expired or all"
            )));
        }
    };
    let seller = match query_value(query, "u") {
        Some(name) => Some(
            resolve_player_any(api, name)
                .ok_or_else(|| ApiError::NotFound(format!("player not found: {name}")))?
                .0,
        ),
        None => None,
    };
    let listings = api.auction_listings_filtered(status, seller, now, limit);
    let records = listings
        .iter()
        .map(|listing| auction_listing_json(api, listing))
        .collect::<Vec<_>>();
    Ok(json!({
        "count": records.len(),
        "limit": limit,
        "status": status.unwrap_or("all"),
        "now": now,
        "listings": records
    }))
}

fn investigate(
    query: &HashMap<String, String>,
    config: &crate::core::config::OverloadConfig,
) -> Result<Value, ApiError> {
    let api = runtime_api()?;
    let db = api.storage_service().map_err(storage_error)?;
    let Some(name) = query_value(query, "u") else {
        return Err(ApiError::BadRequest(
            "query parameter `u` is required".into(),
        ));
    };
    let Some((uuid, resolved)) = resolve_player_any(api, name) else {
        return Err(ApiError::NotFound(format!("player not found: {name}")));
    };
    let (since_secs, since_ts) = parse_since(query)?;
    let limit = parse_limit(query, config)?;
    let profile = player_profile_json(api, uuid, &resolved)?;
    let protect_rows = db
        .co_query(
            &CoFilter {
                actor: Some(resolved.clone()),
                since_ts: Some(since_ts),
                dimension: None,
                center: None,
                radius: None,
                actions: Vec::new(),
                rolled_back: None,
            },
            true,
            limit,
        )
        .map_err(storage_error)?;
    let eco_rows = db
        .eco_transactions(Some(uuid), since_ts, limit)
        .map_err(storage_error)?;

    let co_logs = protect_rows
        .iter()
        .map(protect_row_json)
        .collect::<Vec<_>>();
    let eco_transactions = eco_rows
        .iter()
        .map(|row| eco_row_json(api, row))
        .collect::<Vec<_>>();

    let mut timeline_entries: Vec<(i64, u8, i64, Value)> = Vec::new();
    for row in &protect_rows {
        let details = protect_row_json(row);
        timeline_entries.push((
            row.ts,
            0,
            row.id,
            json!({
                "ts": row.ts,
                "source": "protect",
                "summary": protect_summary(row),
                "details": details
            }),
        ));
    }
    for row in &eco_rows {
        let details = eco_row_json(api, row);
        timeline_entries.push((
            row.time,
            1,
            row.id,
            json!({
                "ts": row.time,
                "source": "economy",
                "summary": eco_summary(api, row),
                "details": details
            }),
        ));
    }
    timeline_entries.sort_by_key(|(ts, source, id, _)| (*ts, *source, *id));
    let timeline = timeline_entries
        .into_iter()
        .map(|(_, _, _, item)| item)
        .collect::<Vec<_>>();

    Ok(json!({
        "profile": profile,
        "co_logs": co_logs,
        "eco_transactions": eco_transactions,
        "timeline": timeline,
        "since_seconds": since_secs,
        "limit": limit
    }))
}

// --- server-thread handlers ----------------------------------------------------------------

fn handle_status(host: &mut dyn ServerHost, api: &OverloadAPI) -> Result<Value, ApiError> {
    let runtime =
        crate::runtime().ok_or_else(|| ApiError::Internal("runtime unavailable".into()))?;
    let modules = runtime
        .registry()
        .names()
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let (rate, mspt) = host.tick_stats();
    let rate = if rate.is_finite() && rate > 0.0 {
        f64::from(rate)
    } else {
        20.0
    };
    let tps = if mspt.is_finite() && mspt > 0.0 {
        rate.min(1000.0 / mspt)
    } else {
        rate
    };
    let tps = if tps.is_finite() { tps.max(0.0) } else { 0.0 };
    let mut players = Vec::new();
    for session in api.sessions().all() {
        let Some(player) = host.player(session.uuid) else {
            continue;
        };
        let dimension = player
            .dimension(host)
            .map(|dimension| dimension.to_string())
            .unwrap_or_else(|| "unknown".into());
        players.push(json!({
            "name": session.name,
            "uuid": uuid_key(session.uuid),
            "dimension": dimension,
            "authenticated": session.authenticated
        }));
    }
    players.sort_by(|left, right| {
        left["name"]
            .as_str()
            .unwrap_or("")
            .cmp(right["name"].as_str().unwrap_or(""))
    });
    let uptime = ai_state().started_at.elapsed().as_secs();
    Ok(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "uptime_seconds": uptime,
        "enabled_modules": modules,
        "tps": (tps * 100.0).round() / 100.0,
        "tick_rate": rate,
        "mspt": (mspt * 1000.0).round() / 1000.0,
        "online": players.len(),
        "players": players,
        "update_available": crate::modules::updates::update_available(),
        "pregen": crate::modules::pregen::status_value()
    }))
}

fn merge_json_object(
    target: &mut Map<String, Value>,
    patch: &Map<String, Value>,
    path: &str,
) -> Result<(), ApiError> {
    for (key, value) in patch {
        let Some(slot) = target.get_mut(key) else {
            return Err(ApiError::BadRequest(format!(
                "unknown config key: {path}.{key}"
            )));
        };
        if slot.is_object() {
            let Some(patch_object) = value.as_object() else {
                return Err(ApiError::BadRequest(format!(
                    "{path}.{key} must be an object"
                )));
            };
            let mut target_object = slot.as_object_mut().expect("checked object");
            merge_json_object(&mut target_object, patch_object, &format!("{path}.{key}"))?;
        } else {
            *slot = value.clone();
        }
    }
    Ok(())
}

pub fn classify_patch(
    old: &OverloadConfig,
    new: &OverloadConfig,
    keys: Vec<String>,
) -> (Vec<&'static str>, Vec<&'static str>) {
    let mut affected: Vec<&'static str> = Vec::new();
    let mut pending_restart: Vec<&'static str> = Vec::new();
    for key in keys {
        let module_name = match key.as_str() {
            "log_events" => None,
            "locale" => Some("locale"),
            "auth" => Some("auth"),
            "antibot" => Some("antibot"),
            "antigrief" => Some("antigrief"),
            "perms" => Some("perms"),
            "admin" | "security" => Some("admin"),
            "resourcepack" => Some("resourcepack"),
            "essentials" => Some("essentials"),
            "protect" => Some("protect"),
            "display" => Some("display"),
            "economy" => Some("economy"),
            "menus" => Some("menus"),
            "shop" => Some("shop"),
            "auction" => Some("auction"),
            "map" => Some("map"),
            "chat_filter" => Some("chat_filter"),
            "chat_translate" => Some("chat_translate"),
            "updates" => Some("updates"),
            "pregen" => Some("pregen"),
            _ => None,
        };
        if let Some(name) = module_name {
            let restart = match key.as_str() {
                "map" => {
                    old.map.tile_storage != new.map.tile_storage
                        || old.map.backfill.force_load_enabled
                            != new.map.backfill.force_load_enabled
                }
                "perms" => old.perms.bootstrap_admins != new.perms.bootstrap_admins,
                _ => false,
            };
            if restart {
                if !pending_restart.contains(&name) {
                    pending_restart.push(name);
                }
            } else if !affected.contains(&name) {
                affected.push(name);
            }
        }
    }
    (affected, pending_restart)
}

fn handle_config_patch(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    patch: Value,
    token_name: &str,
) -> Result<Value, ApiError> {
    let runtime =
        crate::runtime().ok_or_else(|| ApiError::Internal("runtime unavailable".into()))?;
    let Value::Object(patch_object) = patch else {
        return Err(ApiError::BadRequest(
            "PATCH /api/v1/config expects a JSON object".into(),
        ));
    };
    if patch_object.is_empty() {
        return Err(ApiError::BadRequest("empty config patch".into()));
    }
    if patch_object.contains_key("ai_api") {
        return Err(ApiError::BadRequest(
            "ai_api section is read-only via the API; tokens are never changed by PATCH".into(),
        ));
    }
    let current = runtime.config();
    let mut base = serde_json::to_value(&current)
        .map_err(|error| ApiError::Internal(format!("serialize config: {error}")))?;
    let base_object = base
        .as_object_mut()
        .ok_or_else(|| ApiError::Internal("config is not a JSON object".into()))?;
    for (key, value) in &patch_object {
        if key == "log_events" {
            if !value.is_boolean() {
                return Err(ApiError::BadRequest("log_events must be a boolean".into()));
            }
            base_object.insert("log_events".into(), value.clone());
            continue;
        }
        let Some(slot) = base_object.get_mut(key) else {
            return Err(ApiError::BadRequest(format!(
                "unknown config section: {key}"
            )));
        };
        let Some(patch_section) = value.as_object() else {
            return Err(ApiError::BadRequest(format!(
                "config section `{key}` must be a JSON object"
            )));
        };
        let target_section = slot
            .as_object_mut()
            .ok_or_else(|| ApiError::BadRequest(format!("config key `{key}` is not a section")))?;
        merge_json_object(target_section, patch_section, key)?;
    }
    // A masked api_key value from a read response must not overwrite the real secret.
    if base
        .pointer("/chat_translate/api_key")
        .and_then(Value::as_str)
        == Some("***")
    {
        if let Some(slot) = base.pointer_mut("/chat_translate/api_key") {
            *slot = Value::String(current.chat_translate.api_key.clone());
        }
    }
    let new_config: OverloadConfig = serde_json::from_value(base)
        .map_err(|error| ApiError::BadRequest(format!("invalid config value: {error}")))?;
    let position = new_config
        .economy
        .symbol_position
        .trim()
        .to_ascii_lowercase();
    if position != "prefix" && position != "suffix" {
        return Err(ApiError::BadRequest(
            "economy.symbol_position must be `prefix` or `suffix`".into(),
        ));
    }
    // Centralized validation (Configuration 2.0).
    if let Err(errors) = new_config.validate() {
        let message = errors
            .iter()
            .map(|e| format!("{}: {} ({})", e.section, e.field, e.message))
            .collect::<Vec<_>>()
            .join("; ");
        return Err(ApiError::BadRequest(format!(
            "invalid config value: {message}"
        )));
    }
    // Tokens must survive the merge untouched (ai_api cannot be patched at all).
    if new_config.ai_api.tokens.len() != current.ai_api.tokens.len() {
        return Err(ApiError::Internal(
            "ai_api tokens changed unexpectedly during config patch".into(),
        ));
    }
    crate::core::config::save(host, &new_config)
        .map_err(|error| ApiError::Internal(format!("save config: {error}")))?;
    runtime.replace_config(new_config.clone());

    // Determine which modules are affected by the changed config sections.
    // Only those (and their dependents) are reloaded; unrelated modules are untouched.
    let (affected, pending_restart) = classify_patch(
        &current,
        &new_config,
        patch_object.keys().cloned().collect(),
    );

    let mut reload_errors = Vec::new();
    let mut reloaded_modules = Vec::new();

    // Display has its own config application path (clears tabs/sidebars).
    if affected.contains(&"display") {
        match display::apply_config_for_api(host, api, new_config.display.clone()) {
            Ok(_) => reloaded_modules.push(json!("display")),
            Err(error) => reload_errors.push(json!({ "module": "display", "error": error })),
        }
    }
    let non_display_affected: Vec<&str> = affected
        .iter()
        .copied()
        .filter(|name| *name != "display")
        .collect();
    if !non_display_affected.is_empty() {
        let results = runtime
            .registry()
            .reload_affected(api, &new_config, &non_display_affected);
        for (name, outcome) in results {
            match outcome {
                Ok(()) => reloaded_modules.push(json!(name)),
                Err(error) => reload_errors.push(json!({ "module": name, "error": error })),
            }
        }
    }
    crate::modules::resync_command_trees_all(host, api);
    let audit_enabled = current_config()
        .map(|c| c.ai_api.audit_enabled)
        .unwrap_or(true);
    if audit_enabled {
        let keys = patch_object
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(",");
        api.audit_core(
            "ai_api_config_patch",
            Some(token_name),
            &format!("source=ai_api sections={keys}"),
        );
    }
    Ok(json!({
        "ok": true,
        "saved": true,
        "reloaded_modules": reloaded_modules,
        "reload_errors": reload_errors,
        "pending_restart": pending_restart,
        "config": masked_config_json(&new_config)
    }))
}

fn arg_str(args: &Value, key: &str) -> Result<String, ApiError> {
    let Some(value) = args.get(key) else {
        return Err(ApiError::BadRequest(format!("missing argument `{key}`")));
    };
    let text = match value {
        Value::String(text) => text.trim().to_owned(),
        _ => {
            return Err(ApiError::BadRequest(format!(
                "argument `{key}` must be a string"
            )));
        }
    };
    if text.is_empty() {
        return Err(ApiError::BadRequest(format!("argument `{key}` is empty")));
    }
    Ok(text)
}

fn opt_str(args: &Value, key: &str) -> Result<Option<String>, ApiError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => {
            let text = text.trim();
            Ok((!text.is_empty()).then(|| text.to_owned()))
        }
        Some(_) => Err(ApiError::BadRequest(format!(
            "argument `{key}` must be a string"
        ))),
    }
}

fn arg_bool(args: &Value, key: &str) -> Result<bool, ApiError> {
    match args.get(key) {
        Some(Value::Bool(value)) => Ok(*value),
        Some(Value::String(text)) if text.eq_ignore_ascii_case("true") => Ok(true),
        Some(Value::String(text)) if text.eq_ignore_ascii_case("false") => Ok(false),
        Some(_) => Err(ApiError::BadRequest(format!(
            "argument `{key}` must be a boolean"
        ))),
        None => Err(ApiError::BadRequest(format!("missing argument `{key}`"))),
    }
}

fn opt_i32_arg(args: &Value, key: &str) -> Result<Option<i32>, ApiError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => number
            .as_i64()
            .and_then(|value| i32::try_from(value).ok())
            .map(Some)
            .ok_or_else(|| ApiError::BadRequest(format!("argument `{key}` must be an integer"))),
        Some(Value::String(text)) => text
            .trim()
            .parse::<i32>()
            .map(Some)
            .map_err(|_| ApiError::BadRequest(format!("argument `{key}` must be an integer"))),
        Some(_) => Err(ApiError::BadRequest(format!(
            "argument `{key}` must be an integer"
        ))),
    }
}

fn amount_arg(args: &Value, tool: &str) -> Result<i64, ApiError> {
    let Some(value) = args.get("amount") else {
        return Err(ApiError::BadRequest("missing argument `amount`".into()));
    };
    let raw = match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        _ => {
            return Err(ApiError::BadRequest(
                "argument `amount` must be a number or string".into(),
            ));
        }
    };
    economy::parse_cents(&raw, tool == "eco_set").map_err(ApiError::BadRequest)
}

fn tool_coords(args: &Value) -> Result<Option<(i32, i32, i32)>, ApiError> {
    let x = opt_i32_arg(args, "x")?;
    let y = opt_i32_arg(args, "y")?;
    let z = opt_i32_arg(args, "z")?;
    match (x, y, z) {
        (None, None, None) => Ok(None),
        (Some(x), Some(y), Some(z)) => Ok(Some((x, y, z))),
        _ => Err(ApiError::BadRequest(
            "x, y and z must be provided together".into(),
        )),
    }
}

fn handle_tool(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    tool: &str,
    args: Value,
    token_name: &str,
) -> Result<Value, ApiError> {
    if !args.is_object() {
        return Err(ApiError::BadRequest(
            "tool arguments must be a JSON object".into(),
        ));
    }
    // --- authorization: categorize the tool and enforce the concrete scope before execution ---
    let required_scope = match tool {
        "perm_set_group" | "perm_set_node" | "eco_give" | "eco_take" | "eco_set"
        | "protect_rollback" | "protect_restore" => SCOPE_ADMIN_OVERRIDE,
        "player_message" | "display_reload" => SCOPE_ADMIN_MODERATE,
        _ => SCOPE_ACTIONS,
    };
    let cfg = current_config()
        .map(|c| c.ai_api.clone())
        .unwrap_or_default();
    let security = current_config()
        .map(|c| c.security.clone())
        .unwrap_or_default();
    let token = cfg.tokens.iter().find(|t| t.name == token_name).cloned();
    if cfg.security_mode.to_ascii_lowercase() != "relaxed"
        && cfg.enforce_scopes
        && security.eff_enforce_strict_tool_scopes()
    {
        let Some(token) = token else {
            return Err(ApiError::Forbidden(format!(
                "token `{token_name}` not found"
            )));
        };
        if !token_has_scope(&token, required_scope) {
            return Err(ApiError::Forbidden(format!(
                "token `{}` lacks required scope `{}`",
                token_name, required_scope
            )));
        }
        // legacy `actions` must never grant admin:override
        if required_scope == SCOPE_ADMIN_OVERRIDE
            && token.scopes.iter().any(|s| {
                let s = s.trim().to_ascii_lowercase();
                s == "actions" || s == SCOPE_ACTIONS
            })
            && !token
                .scopes
                .iter()
                .any(|s| s.trim() == SCOPE_ADMIN_OVERRIDE)
        {
            return Err(ApiError::Forbidden(format!(
                "token `{}` cannot use admin:override via legacy actions scope",
                token_name
            )));
        }
    }
    let db = api.storage_service().map_err(storage_error)?;
    let result = match tool {
        "perm_set_group" => {
            let player = arg_str(&args, "player")?;
            let group_name = arg_str(&args, "group")?;
            let Some((uuid, name)) = resolve_player_with_host(api, host, &player) else {
                return Err(ApiError::NotFound(format!("player not found: {player}")));
            };
            let group = db
                .perm_group_by_name(&group_name)
                .map_err(storage_error)?
                .ok_or_else(|| ApiError::NotFound(format!("group not found: {group_name}")))?;
            db.perm_user_clear_groups(uuid).map_err(storage_error)?;
            db.perm_user_set_group(uuid, group.id)
                .map_err(storage_error)?;
            api.permission_service().invalidate();
            crate::modules::resync_command_trees_all(host, api);
            json!({
                "ok": true,
                "tool": tool,
                "player": name,
                "uuid": uuid_key(uuid),
                "group": group.name,
                "weight": group.weight
            })
        }
        "perm_set_node" => {
            let target_type = arg_str(&args, "target_type")?.to_ascii_lowercase();
            let target = arg_str(&args, "target")?;
            let node = arg_str(&args, "node")?;
            let allowed = arg_bool(&args, "allowed")?;
            match target_type.as_str() {
                "user" => {
                    let Some((uuid, name)) = resolve_player_with_host(api, host, &target) else {
                        return Err(ApiError::NotFound(format!("player not found: {target}")));
                    };
                    db.perm_user_set_node(uuid, &node, allowed)
                        .map_err(storage_error)?;
                    api.permission_service().invalidate();
                    crate::modules::resync_command_trees_all(host, api);
                    json!({
                        "ok": true,
                        "tool": tool,
                        "target_type": "user",
                        "target": name,
                        "uuid": uuid_key(uuid),
                        "node": node,
                        "allowed": allowed
                    })
                }
                "group" => {
                    let group = db
                        .perm_group_by_name(&target)
                        .map_err(storage_error)?
                        .ok_or_else(|| ApiError::NotFound(format!("group not found: {target}")))?;
                    db.perm_group_set_node(group.id, &node, allowed)
                        .map_err(storage_error)?;
                    api.permission_service().invalidate();
                    crate::modules::resync_command_trees_all(host, api);
                    json!({
                        "ok": true,
                        "tool": tool,
                        "target_type": "group",
                        "target": group.name,
                        "node": node,
                        "allowed": allowed
                    })
                }
                other => {
                    return Err(ApiError::BadRequest(format!(
                        "target_type must be `user` or `group`, got `{other}`"
                    )));
                }
            }
        }
        "eco_give" | "eco_take" | "eco_set" => {
            let player = arg_str(&args, "player")?;
            let Some((uuid, name)) = resolve_player_with_host(api, host, &player) else {
                return Err(ApiError::NotFound(format!("player not found: {player}")));
            };
            let cents = amount_arg(&args, tool)?;
            let reason = format!("ai_api:{tool}");
            let actor = crate::runtime()
                .and_then(|rt| {
                    let ctx = rt
                        .registry()
                        .context_for_module(&crate::modules::ai_api::AI_API)?;
                    rt.registry().actor_from_context(&ctx)
                })
                .unwrap_or_else(trusted_core_actor);
            let balance = match tool {
                "eco_give" => api.deposit_with_actor(&actor, &Target::player(uuid), cents, &reason),
                "eco_take" => {
                    api.withdraw_with_actor(&actor, &Target::player(uuid), cents, &reason)
                }
                _ => api.set_balance_with_actor(&actor, &Target::player(uuid), cents, &reason),
            }
            .map_err(economy_error)?;
            json!({
                "ok": true,
                "tool": tool,
                "player": name,
                "uuid": uuid_key(uuid),
                "amount_cents": cents,
                "amount": api.format_balance(cents),
                "balance_cents": balance,
                "balance": api.format_balance(balance)
            })
        }
        "protect_rollback" | "protect_restore" => {
            let restore = tool == "protect_restore";
            let actor = match opt_str(&args, "player")? {
                Some(name) if !name.starts_with('#') => resolve_player_with_host(api, host, &name)
                    .map(|(_, resolved)| resolved)
                    .or(Some(name)),
                other => other,
            };
            let since_secs = match opt_str(&args, "since")? {
                Some(raw) => protect::parse_duration_secs(&raw).map_err(ApiError::BadRequest)?,
                None => 3600,
            };
            let center = tool_coords(&args)?;
            let radius = opt_i32_arg(&args, "radius")?;
            if radius.is_some_and(|value| value < 0) {
                return Err(ApiError::BadRequest("radius must be non-negative".into()));
            }
            let dimension = opt_str(&args, "dim")?;
            let outcome = protect::history_from_api(
                host,
                api,
                actor.as_deref(),
                since_secs,
                center,
                radius,
                dimension,
                restore,
            )
            .map_err(ApiError::BadRequest)?;
            json!({
                "ok": true,
                "tool": tool,
                "actor": actor,
                "since_seconds": since_secs,
                "matched": outcome.matched,
                "applied": outcome.applied,
                "skipped": outcome.skipped,
                "marked": outcome.marked,
                "rolled_back": !restore
            })
        }
        "player_message" => {
            let player_name = arg_str(&args, "player")?;
            let text = arg_str(&args, "text")?;
            let Some((uuid, name)) = resolve_player_with_host(api, host, &player_name) else {
                return Err(ApiError::NotFound(format!(
                    "player not found: {player_name}"
                )));
            };
            let Some(player) = host.player(uuid) else {
                return Err(ApiError::NotFound(format!("player is not online: {name}")));
            };
            let delivered = player
                .tell(host, Text::literal(text.clone()))
                .map_err(|error| ApiError::Internal(format!("message error: {error:?}")))?;
            json!({
                "ok": true,
                "tool": tool,
                "player": name,
                "uuid": uuid_key(uuid),
                "delivered": delivered,
                "text": text
            })
        }
        "display_reload" => {
            let message = display::reload_from_api(host, api).map_err(ApiError::BadRequest)?;
            json!({
                "ok": true,
                "tool": tool,
                "message": message
            })
        }
        other => {
            return Err(ApiError::NotFound(format!(
                "unknown tool: {other}; available: perm_set_group, perm_set_node, eco_give, eco_take, eco_set, protect_rollback, protect_restore, player_message, display_reload"
            )));
        }
    };
    let override_status = current_config()
        .ok()
        .and_then(|c| {
            c.ai_api
                .tokens
                .iter()
                .find(|t| t.name == token_name)
                .cloned()
        })
        .map(|t| token_has_scope(&t, SCOPE_ADMIN_OVERRIDE))
        .unwrap_or(false);
    let audit_enabled = current_config()
        .map(|c| c.ai_api.audit_enabled)
        .unwrap_or(true);
    if audit_enabled {
        api.audit_core(
            "ai_api_tool",
            Some(token_name),
            &format!(
                "source=ai_api tool={tool} args={args} override={}",
                override_status
            ),
        );
    }
    Ok(result)
}
