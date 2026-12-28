//! Optional chat translator: `Translator` trait with `none`/`mock`/`libretranslate` adapters,
//! per-player `/lang` preference persisted in SQLite plus an in-memory `uuid -> lang` cache,
//! client-locale fallback (`client_information_updated`), label protection and an in-memory TTL
//! cache keyed by `(hash(text), target_lang)`. Translation runs off-thread so the server thread
//! never waits on the network; failures/timeouts fall back to the original message.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io::{Read, Write},
    net::{TcpStream, ToSocketAddrs},
    sync::{
        Arc, LazyLock, Mutex, MutexGuard,
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::{Duration, Instant},
};

use mod_api::{
    Command, CommandArgumentValue, CommandInvocation, CommandSource, Flow, RegisterCommandsEvent,
    RunModCommandEvent, ServerHost, Text,
};

use crate::{
    api::{
        OverloadAPI,
        text::{colored, plain},
    },
    core::{
        config::{ChatTranslateConfig, OverloadConfig},
        module::OverloadModule,
    },
};

pub const PERM_LANG: &str = "overload.chat.lang";
const FAILURE_RETRY: Duration = Duration::from_secs(5);
const CLEANUP_INTERVAL: Duration = Duration::from_secs(60);

// --- translator abstraction ----------------------------------------------------------------

/// Pluggable translation provider. Called only from background translation threads.
pub trait Translator: Send + Sync {
    fn name(&self) -> &'static str;
    fn translate(
        &self,
        text: &str,
        source: &str,
        target: &str,
        timeout: Duration,
    ) -> Result<String, String>;
}

/// Disabled / no-op provider.
pub struct NoneTranslator;

impl Translator for NoneTranslator {
    fn name(&self) -> &'static str {
        "none"
    }

    fn translate(
        &self,
        _text: &str,
        _source: &str,
        _target: &str,
        _timeout: Duration,
    ) -> Result<String, String> {
        Err("translator is disabled".into())
    }
}

/// Deterministic local provider for tests and pipeline verification (no network).
pub struct MockTranslator;

impl Translator for MockTranslator {
    fn name(&self) -> &'static str {
        "mock"
    }

    fn translate(
        &self,
        text: &str,
        _source: &str,
        target: &str,
        _timeout: Duration,
    ) -> Result<String, String> {
        Ok(format!("[mock:{target}] {text}"))
    }
}

/// Plain-HTTP LibreTranslate / compatible adapter (std-only; HTTPS endpoints are refused
/// because no TLS crate is bundled — players then receive the original message).
pub struct HttpTranslator {
    endpoint: String,
    api_key: String,
}

fn parse_http_endpoint(endpoint: &str) -> Option<(String, String, u16, String)> {
    let rest = endpoint.trim().strip_prefix("http://")?;
    if rest.is_empty() {
        return None;
    }
    let (authority, path) = match rest.split_once('/') {
        Some((authority, path)) => (authority, format!("/{path}")),
        None => (rest, "/".to_owned()),
    };
    if authority.is_empty() {
        return None;
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) if !host.is_empty() && !port.is_empty() => {
            (host.to_owned(), port.parse::<u16>().ok()?)
        }
        Some(_) => return None,
        None => (authority.to_owned(), 80u16),
    };
    let path = if path == "/" { "/translate".to_owned() } else { path };
    Some((authority.to_owned(), host, port, path))
}

fn decode_chunked(mut body: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let Some(line_end) = body.windows(2).position(|window| window == b"\r\n") else {
            return Err("invalid chunked response".into());
        };
        let line = std::str::from_utf8(&body[..line_end]).map_err(|_| "invalid chunk size")?;
        let size_text = line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_text, 16).map_err(|_| "invalid chunk size")?;
        body = &body[line_end + 2..];
        if size == 0 {
            break;
        }
        if body.len() < size + 2 {
            return Err("truncated chunk".into());
        }
        out.extend_from_slice(&body[..size]);
        body = &body[size + 2..];
    }
    Ok(out)
}

impl Translator for HttpTranslator {
    fn name(&self) -> &'static str {
        "http"
    }

    fn translate(
        &self,
        text: &str,
        source: &str,
        target: &str,
        timeout: Duration,
    ) -> Result<String, String> {
        let Some((authority, host, port, path)) = parse_http_endpoint(&self.endpoint) else {
            return Err("translator endpoint must be a plain http:// URL".into());
        };
        let mut payload = serde_json::Map::new();
        payload.insert("q".into(), text.into());
        payload.insert("source".into(), source.into());
        payload.insert("target".into(), target.into());
        payload.insert("format".into(), "text".into());
        if !self.api_key.is_empty() {
            payload.insert("api_key".into(), self.api_key.clone().into());
        }
        let body = serde_json::Value::Object(payload).to_string();
        let address = format!("{host}:{port}");
        let connect_to = address
            .to_socket_addrs()
            .map_err(|error| format!("resolve {address}: {error}"))?
            .next()
            .ok_or_else(|| format!("resolve {address}: no address"))?;
        let mut socket = TcpStream::connect_timeout(&connect_to, timeout)
            .map_err(|error| format!("connect {address}: {error}"))?;
        socket
            .set_read_timeout(Some(timeout))
            .map_err(|error| format!("read timeout: {error}"))?;
        socket
            .set_write_timeout(Some(timeout))
            .map_err(|error| format!("write timeout: {error}"))?;
        let request = format!(
            "POST {path} HTTP/1.1\r\nHost: {authority}\r\nContent-Type: application/json\r\nAccept: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        socket
            .write_all(request.as_bytes())
            .map_err(|error| format!("write request: {error}"))?;
        let mut response = Vec::new();
        let mut buffer = [0u8; 4096];
        loop {
            match socket.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => {
                    response.extend_from_slice(&buffer[..read]);
                    if response.len() > 1024 * 1024 {
                        return Err("translator response too large".into());
                    }
                }
                Err(error) => {
                    if response.is_empty() {
                        return Err(format!("read response: {error}"));
                    }
                    break;
                }
            }
        }
        let split = response
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .ok_or("malformed HTTP response")?;
        let headers = String::from_utf8_lossy(&response[..split]);
        let status_line = headers.lines().next().unwrap_or("");
        if !status_line.contains(" 200 ") && !status_line.ends_with(" 200") {
            return Err(format!("translator HTTP error: {status_line}"));
        }
        let mut raw_body = response[split + 4..].to_vec();
        if headers.to_ascii_lowercase().contains("transfer-encoding: chunked") {
            raw_body = decode_chunked(&raw_body)?;
        }
        let parsed: serde_json::Value =
            serde_json::from_slice(&raw_body).map_err(|error| format!("decode response: {error}"))?;
        let translated = parsed
            .get("translatedText")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .ok_or("translator response has no translatedText")?;
        Ok(translated.to_owned())
    }
}

fn build_translator(config: &ChatTranslateConfig) -> Option<Arc<dyn Translator>> {
    let provider = config.provider.trim().to_ascii_lowercase();
    if !config.enabled {
        return None;
    }
    match provider.as_str() {
        "none" => Some(Arc::new(NoneTranslator)),
        "mock" => Some(Arc::new(MockTranslator)),
        "libretranslate" | "http" | "libre" => {
            let endpoint = config.endpoint.trim();
            if parse_http_endpoint(endpoint).is_none() {
                return None;
            }
            Some(Arc::new(HttpTranslator {
                endpoint: endpoint.to_owned(),
                api_key: config.api_key.clone(),
            }))
        }
        _ => None,
    }
}

/// True when the translator is enabled and has a usable provider configuration.
pub(crate) fn pipeline_ready() -> bool {
    let state = state();
    if !state.config.enabled {
        return false;
    }
    let provider = state.config.provider.trim().to_ascii_lowercase();
    match provider.as_str() {
        "mock" => true,
        "libretranslate" | "http" | "libre" => parse_http_endpoint(state.config.endpoint.trim()).is_some(),
        _ => false,
    }
}

pub(crate) fn max_length() -> usize {
    state().config.max_length.max(1)
}

pub(crate) fn timeout_ms() -> u64 {
    state().config.timeout_ms.max(1)
}

pub(crate) fn provider_name() -> String {
    let state = state();
    let provider = state.config.provider.trim().to_ascii_lowercase();
    if provider.is_empty() { "none".into() } else { provider }
}

// --- text hash, cache and labels -----------------------------------------------------------

/// FNV-1a 64-bit hash of the message text (cache key half).
pub(crate) fn fast_hash(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Lookup {
    Hit(String),
    Failed,
    Pending,
    Miss,
}

#[derive(Clone, Debug)]
enum CacheEntry {
    Translated { text: String, expires_at: Instant },
    Failed { at: Instant },
}

#[derive(Default)]
struct TranslationCache {
    entries: HashMap<(u64, String), CacheEntry>,
}

impl TranslationCache {
    fn lookup(&self, key: &(u64, String), now: Instant) -> Lookup {
        match self.entries.get(key) {
            Some(CacheEntry::Translated { text, expires_at }) if now < *expires_at => {
                Lookup::Hit(text.clone())
            }
            Some(CacheEntry::Failed { at }) if now.duration_since(*at) < FAILURE_RETRY => {
                Lookup::Failed
            }
            _ => Lookup::Miss,
        }
    }

    fn insert_translated(&mut self, key: (u64, String), text: String, ttl: Duration, now: Instant) {
        self.entries.insert(
            key,
            CacheEntry::Translated {
                text,
                expires_at: now + ttl,
            },
        );
    }

    fn insert_failed(&mut self, key: (u64, String), now: Instant) {
        self.entries.insert(key, CacheEntry::Failed { at: now });
    }

    fn cleanup(&mut self, now: Instant) {
        self.entries.retain(|_, entry| match entry {
            CacheEntry::Translated { expires_at, .. } => now < *expires_at,
            CacheEntry::Failed { at } => now.duration_since(*at) < FAILURE_RETRY,
        });
    }
}

/// Replaces `[pos]`, `[coords]`, `[bal]`, `[item]` (case-insensitive) with `{0}`, `{1}`, ...
/// returning the protected text and the original tokens for restoration.
pub(crate) fn protect_labels(text: &str) -> (String, Vec<String>) {
    const TOKENS: [&str; 4] = ["[pos]", "[coords]", "[bal]", "[item]"];
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut originals = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '[' {
            let mut matched = None;
            for token in TOKENS {
                let token_chars: Vec<char> = token.chars().collect();
                if index + token_chars.len() <= chars.len()
                    && chars[index..index + token_chars.len()]
                        .iter()
                        .zip(&token_chars)
                        .all(|(a, b)| a.to_ascii_lowercase() == *b)
                {
                    let original: String = chars[index..index + token_chars.len()].iter().collect();
                    matched = Some((token_chars.len(), original));
                    break;
                }
            }
            if let Some((len, original)) = matched {
                out.push_str(&format!("{{{}}}", originals.len()));
                originals.push(original);
                index += len;
                continue;
            }
        }
        out.push(chars[index]);
        index += 1;
    }
    (out, originals)
}

pub(crate) fn restore_labels(translated: &str, originals: &[String]) -> String {
    let mut out = translated.to_owned();
    for (index, original) in originals.iter().enumerate() {
        out = out.replace(&format!("{{{index}}}"), original);
    }
    out
}

// --- module state --------------------------------------------------------------------------

struct TranslationResult {
    key: (u64, String),
    result: Result<String, String>,
}

struct TranslateState {
    config: ChatTranslateConfig,
    lang_cache: HashMap<u128, String>,
    client_locales: HashMap<u128, String>,
    cache: TranslationCache,
    in_flight: HashSet<(u64, String)>,
    tx: Sender<TranslationResult>,
    rx: Receiver<TranslationResult>,
    next_cleanup: Instant,
}

impl Default for TranslateState {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            config: ChatTranslateConfig::default(),
            lang_cache: HashMap::new(),
            client_locales: HashMap::new(),
            cache: TranslationCache::default(),
            in_flight: HashSet::new(),
            tx,
            rx,
            next_cleanup: Instant::now(),
        }
    }
}

static STATE: LazyLock<Mutex<TranslateState>> = LazyLock::new(|| Mutex::new(TranslateState::default()));

fn state() -> MutexGuard<'static, TranslateState> {
    STATE.lock().unwrap_or_else(|error| error.into_inner())
}

pub fn is_enabled() -> bool {
    state().config.enabled
}

// --- language preferences ------------------------------------------------------------------

pub(crate) fn normalize_lang_code(raw: &str) -> Option<String> {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    if matches!(lower.as_str(), "auto" | "off") {
        return Some(lower);
    }
    let primary = lower.split(['_', '-']).next().unwrap_or("");
    if (2..=5).contains(&primary.len()) && primary.chars().all(|ch| ch.is_ascii_alphabetic()) {
        Some(primary.to_owned())
    } else {
        None
    }
}

pub(crate) fn default_lang() -> String {
    normalize_lang_code(&state().config.default_lang)
        .filter(|code| !matches!(code.as_str(), "auto" | "off"))
        .unwrap_or_else(|| "en".to_owned())
}

fn stored_preference(api: &OverloadAPI, uuid: u128) -> String {
    if let Some(cached) = state().lang_cache.get(&uuid) {
        return cached.clone();
    }
    let stored = api
        .storage()
        .ok()
        .and_then(|db| db.chat_lang(uuid).ok().flatten())
        .and_then(|raw| normalize_lang_code(&raw))
        .unwrap_or_else(|| "auto".to_owned());
    state().lang_cache.insert(uuid, stored.clone());
    stored
}

pub(crate) fn preference(api: &OverloadAPI, uuid: u128) -> String {
    stored_preference(api, uuid)
}

pub(crate) fn client_locale(uuid: u128) -> Option<String> {
    state().client_locales.get(&uuid).cloned()
}

pub(crate) fn source_language(api: &OverloadAPI, uuid: u128) -> String {
    let pref = stored_preference(api, uuid);
    if !matches!(pref.as_str(), "auto" | "off") {
        return pref;
    }
    client_locale(uuid).unwrap_or_else(default_lang)
}

/// Target language for a recipient, or `None` when translation is turned off for that player.
pub(crate) fn target_language(api: &OverloadAPI, uuid: u128) -> Option<String> {
    match stored_preference(api, uuid).as_str() {
        "off" => None,
        "auto" => Some(client_locale(uuid).unwrap_or_else(default_lang)),
        code => Some(code.to_owned()),
    }
}

pub(crate) fn set_player_lang(api: &OverloadAPI, uuid: u128, raw: &str) -> Result<String, String> {
    let Some(code) = normalize_lang_code(raw) else {
        return Err(
            "Некорректный код языка. Используйте: /lang auto, /lang off или код из 2–5 латинских букв (ru, sv, en, uk...)."
                .into(),
        );
    };
    let db = api.storage().map_err(|error| error.to_string())?;
    db.set_chat_lang(uuid, &code).map_err(|error| error.to_string())?;
    state().lang_cache.insert(uuid, code.clone());
    Ok(code)
}

/// `client_information_updated`: Horizon 26.4.1 reports the player's client locale
/// (`ClientInfo.language`, e.g. `ru_ru`), used as the `auto` fallback.
pub fn on_client_information(player: u128, language: &str) {
    if let Some(code) = normalize_lang_code(language).filter(|code| !matches!(code.as_str(), "auto" | "off")) {
        state().client_locales.insert(player, code);
    }
}

pub fn on_player_logout(player: u128) {
    state().client_locales.remove(&player);
}

/// Groups recipients by unique target language excluding the source language.
/// Returns `(target_lang, uuids)` sorted by language.
pub(crate) fn group_by_language(
    recipients: &[(u128, Option<String>)],
    source_lang: &str,
) -> Vec<(String, Vec<u128>)> {
    let mut grouped: BTreeMap<String, Vec<u128>> = BTreeMap::new();
    for (uuid, target) in recipients {
        let Some(target) = target else {
            continue;
        };
        let target = target.to_ascii_lowercase();
        if target.is_empty() || target == source_lang {
            continue;
        }
        grouped.entry(target).or_default().push(*uuid);
    }
    grouped.into_iter().collect()
}

// --- translation cache API -----------------------------------------------------------------

pub(crate) fn lookup_translation(text: &str, target: &str) -> Lookup {
    let key = (fast_hash(text), target.to_ascii_lowercase());
    let state = state();
    if state.in_flight.contains(&key) {
        return Lookup::Pending;
    }
    state.cache.lookup(&key, Instant::now())
}

/// Starts background translation for each target language not already cached or in flight.
/// Never blocks the caller.
pub(crate) fn request_translations(text: String, source_lang: String, targets: Vec<String>) {
    let config = {
        let state = state();
        if !state.config.enabled {
            return;
        }
        state.config.clone()
    };
    let Some(translator) = build_translator(&config) else {
        return;
    };
    if matches!(translator.name(), "none") {
        return;
    }
    let hash = fast_hash(&text);
    let now = Instant::now();
    let mut jobs: Vec<((u64, String), String)> = Vec::new();
    {
        let mut state = state();
        for target in targets {
            let target = target.trim().to_ascii_lowercase();
            if target.is_empty() {
                continue;
            }
            let key = (hash, target.clone());
            if state.in_flight.contains(&key) {
                continue;
            }
            match state.cache.lookup(&key, now) {
                Lookup::Hit(_) | Lookup::Failed | Lookup::Pending => continue,
                Lookup::Miss => {}
            }
            state.in_flight.insert(key.clone());
            jobs.push((key, target));
        }
    }
    if jobs.is_empty() {
        return;
    }
    let timeout = Duration::from_millis(config.timeout_ms.clamp(50, 30_000));
    let source = source_lang.to_ascii_lowercase();
    let tx = state().tx.clone();
    for (key, target) in jobs {
        let translator = translator.clone();
        let tx = tx.clone();
        let text = text.clone();
        let source = source.clone();
        let thread_key = key.clone();
        let spawned = thread::Builder::new()
            .name("overload-chat-translate".into())
            .spawn(move || {
                let result = translator.translate(&text, &source, &target, timeout);
                let _ = tx.send(TranslationResult {
                    key: thread_key,
                    result,
                });
            });
        if spawned.is_err() {
            let mut state = state();
            state.in_flight.remove(&key);
            state.cache.insert_failed(key, Instant::now());
        }
    }
}

fn drain_results() {
    let results: Vec<TranslationResult> = {
        let state = state();
        let mut collected = Vec::new();
        while let Ok(result) = state.rx.try_recv() {
            collected.push(result);
        }
        collected
    };
    if results.is_empty() {
        return;
    }
    let mut state = state();
    let now = Instant::now();
    let ttl = Duration::from_secs(state.config.cache_ttl_seconds.max(1));
    for result in results {
        state.in_flight.remove(&result.key);
        match result.result {
            Ok(text) if !text.trim().is_empty() => {
                state.cache.insert_translated(result.key, text, ttl, now);
            }
            _ => state.cache.insert_failed(result.key, now),
        }
    }
}

// --- module --------------------------------------------------------------------------------

pub struct ChatTranslateModule;

pub static CHAT_TRANSLATE: ChatTranslateModule = ChatTranslateModule;

impl OverloadModule for ChatTranslateModule {
    fn name(&self) -> &'static str {
        "chat_translate"
    }

    fn on_enable(&self, _api: &OverloadAPI, config: &OverloadConfig) -> Result<(), String> {
        let cfg = &config.chat_translate;
        let provider = cfg.provider.trim().to_ascii_lowercase();
        let provider = if provider.is_empty() { "none".to_owned() } else { provider };
        if !matches!(provider.as_str(), "none" | "mock" | "libretranslate" | "libre" | "http") {
            let mut state = state();
            state.config.enabled = false;
            return Err(format!(
                "chat_translate.provider: неизвестный провайдер `{provider}` (none, mock, libretranslate или http)"
            ));
        }
        if cfg.timeout_ms == 0 {
            let mut state = state();
            state.config.enabled = false;
            return Err("chat_translate.timeout_ms должен быть больше нуля".into());
        }
        let default_lang = normalize_lang_code(&cfg.default_lang)
            .filter(|code| !matches!(code.as_str(), "auto" | "off"))
            .unwrap_or_else(|| "en".to_owned());
        let mut state = state();
        state.config = cfg.clone();
        state.config.provider = provider;
        state.config.default_lang = default_lang;
        state.cache = TranslationCache::default();
        state.in_flight.clear();
        state.next_cleanup = Instant::now() + CLEANUP_INTERVAL;
        Ok(())
    }

    fn on_disable(&self, _api: &OverloadAPI) {
        let mut state = state();
        state.config.enabled = false;
        state.cache = TranslationCache::default();
        state.in_flight.clear();
    }

    fn on_tick(
        &self,
        _host: &mut dyn ServerHost,
        _api: &OverloadAPI,
        _config: &OverloadConfig,
    ) {
        drain_results();
        let due = {
            let state = state();
            Instant::now() >= state.next_cleanup
        };
        if due {
            let now = Instant::now();
            let mut state = state();
            state.cache.cleanup(now);
            state.next_cleanup = now + CLEANUP_INTERVAL;
        }
    }
}

pub fn register_commands(event: &mut RegisterCommandsEvent<'_>) {
    event.commands.push(Command::new("lang [code:word]"));
}

fn word_arg<'a>(invocation: &'a CommandInvocation, name: &str) -> Option<&'a str> {
    invocation
        .arguments
        .iter()
        .find(|argument| argument.name == name)
        .and_then(|argument| match &argument.value {
            CommandArgumentValue::String(value) => Some(value.as_str()),
            _ => None,
        })
}

fn player_uuid(source: &CommandSource) -> Option<u128> {
    match source {
        CommandSource::Player { player, .. } => Some(player.uuid()),
        _ => None,
    }
}

fn disabled_note() -> &'static str {
    if state().config.enabled {
        ""
    } else {
        " Переводчик сейчас выключен в конфигурации."
    }
}

fn status_line(api: &OverloadAPI, uuid: u128) -> String {
    let pref = preference(api, uuid);
    let locale = client_locale(uuid).unwrap_or_else(|| "нет данных".into());
    let effective = match target_language(api, uuid) {
        Some(lang) => lang,
        None => "перевод отключён".into(),
    };
    let translator = if state().config.enabled {
        format!("включён ({})", provider_name())
    } else {
        "выключен".into()
    };
    format!(
        "Язык перевода: {pref} (локаль клиента: {locale}; эффективный: {effective}); переводчик: {translator}."
    )
}

pub fn run_mod_command(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    event: &mut RunModCommandEvent<'_>,
) -> Flow {
    let Some(root) = event.command.literals.first() else {
        return Flow::Continue;
    };
    if !root.eq_ignore_ascii_case("lang") {
        return Flow::Continue;
    }
    let Some(uuid) = player_uuid(event.source) else {
        let _ = host
            .commands()
            .feedback(colored("Команда доступна только игроку.", "red"));
        return Flow::Cancel;
    };
    if !api.has_permission(uuid, PERM_LANG) {
        let _ = host.commands().feedback(colored(
            format!("Недостаточно прав: нужно право {PERM_LANG}."),
            "red",
        ));
        return Flow::Cancel;
    }
    let lines: Vec<Text> = match word_arg(event.command, "code") {
        None => vec![plain(status_line(api, uuid))],
        Some(raw) => match set_player_lang(api, uuid, raw) {
            Ok(code) => match code.as_str() {
                "auto" => {
                    let locale = client_locale(uuid).unwrap_or_else(default_lang);
                    vec![colored(
                        format!(
                            "Язык перевода: auto — используется локаль клиента ({locale}).{}",
                            disabled_note()
                        ),
                        "green",
                    )]
                }
                "off" => vec![colored(
                    format!("Перевод сообщений отключён для вас.{}", disabled_note()),
                    "green",
                )],
                other => vec![colored(
                    format!("Язык перевода установлен: {other}.{}", disabled_note()),
                    "green",
                )],
            },
            Err(error) => vec![colored(error, "red")],
        },
    };
    for line in lines {
        let _ = host.commands().feedback(line);
    }
    Flow::Cancel
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_codes_normalize() {
        assert_eq!(normalize_lang_code("RU_ru").as_deref(), Some("ru"));
        assert_eq!(normalize_lang_code("en_us").as_deref(), Some("en"));
        assert_eq!(normalize_lang_code("sv").as_deref(), Some("sv"));
        assert_eq!(normalize_lang_code("AUTO").as_deref(), Some("auto"));
        assert_eq!(normalize_lang_code("off").as_deref(), Some("off"));
        assert_eq!(normalize_lang_code("x"), None);
        assert_eq!(normalize_lang_code("123"), None);
        assert_eq!(normalize_lang_code(""), None);
    }

    #[test]
    fn labels_are_protected_and_restored() {
        let (protected, originals) = protect_labels("привет [pos] цена [BAL] вещь [item] и [coords] [pos]");
        assert_eq!(protected, "привет {0} цена {1} вещь {2} и {3} {4}");
        assert_eq!(
            originals,
            vec!["[pos]", "[BAL]", "[item]", "[coords]", "[pos]"]
        );
        let translated = "[mock:sv] привет {0} цена {1} вещь {2} и {3} {4}";
        assert_eq!(
            restore_labels(translated, &originals),
            "[mock:sv] привет [pos] цена [BAL] вещь [item] и [coords] [pos]"
        );
    }

    #[test]
    fn unique_languages_grouped_for_many_players() {
        let mut recipients = Vec::new();
        for index in 0..10u128 {
            let target = match index % 3 {
                0 => Some("ru".to_owned()),
                1 => Some("sv".to_owned()),
                _ => Some("uk".to_owned()),
            };
            recipients.push((index, target));
        }
        recipients.push((99, None));
        recipients.push((100, Some("ru".to_owned())));
        let groups = group_by_language(&recipients, "ru");
        let languages: Vec<&str> = groups.iter().map(|(lang, _)| lang.as_str()).collect();
        assert_eq!(languages, vec!["sv", "uk"]);
        assert_eq!(groups[0].1.len(), 3);
        assert_eq!(groups[1].1.len(), 3);
    }

    #[test]
    fn translation_cache_respects_ttl_and_failures() {
        let mut cache = TranslationCache::default();
        let key = (fast_hash("привет"), "sv".to_owned());
        let now = Instant::now();
        assert_eq!(cache.lookup(&key, now), Lookup::Miss);
        cache.insert_translated(key.clone(), "[mock:sv] привет".into(), Duration::from_secs(10), now);
        assert_eq!(
            cache.lookup(&key, now + Duration::from_secs(5)),
            Lookup::Hit("[mock:sv] привет".into())
        );
        assert_eq!(cache.lookup(&key, now + Duration::from_secs(11)), Lookup::Miss);
        let failed_key = (fast_hash("ошибка"), "sv".to_owned());
        cache.insert_failed(failed_key.clone(), now);
        assert_eq!(cache.lookup(&failed_key, now + Duration::from_secs(1)), Lookup::Failed);
        assert_eq!(cache.lookup(&failed_key, now + Duration::from_secs(6)), Lookup::Miss);
        cache.cleanup(now + Duration::from_secs(12));
        assert!(cache.entries.is_empty());
    }

    #[test]
    fn mock_and_none_providers() {
        let mock = MockTranslator;
        assert_eq!(
            mock.translate("привет {0}", "ru", "sv", Duration::from_millis(50)),
            Ok("[mock:sv] привет {0}".to_owned())
        );
        let none = NoneTranslator;
        assert!(none.translate("привет", "ru", "sv", Duration::from_millis(50)).is_err());
    }
}
