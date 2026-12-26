//! Protection checks exposed by [`crate::api::OverloadAPI`]: connection floods, login limits and
//! per-player traffic rate limits. Modules configure and query this shared state; future modules
//! can call the same checks without knowing how `antibot` or `antigrief` are implemented.

use std::{
    collections::{HashMap, VecDeque},
    net::IpAddr,
    str::FromStr,
    sync::{
        Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

fn normalize_ip(address: &str) -> Option<IpAddr> {
    let ip: IpAddr = address.trim().parse().ok()?;
    Some(normalize_addr(ip))
}

fn normalize_addr(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6
            .to_ipv4_mapped()
            .map(IpAddr::V4)
            .unwrap_or(IpAddr::V6(v6)),
        other => other,
    }
}

/// An IP address or CIDR network, e.g. `192.168.1.5` or `192.168.0.0/16`.
///
/// Used by the anti-bot whitelist so loopback and private LAN ranges can be excluded from the
/// connection limits without listing every host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IpNet {
    network: IpAddr,
    prefix: u8,
}

impl IpNet {
    /// Parses `ADDR` or `ADDR/PREFIX`; the prefix defaults to the full address length.
    pub fn parse(entry: &str) -> Option<Self> {
        let entry = entry.trim();
        let (address, prefix) = match entry.split_once('/') {
            Some((address, prefix)) => (address, Some(prefix)),
            None => (entry, None),
        };
        let mut network: IpAddr = address.trim().parse().ok()?;
        let max = match network {
            IpAddr::V4(_) => 32,
            IpAddr::V6(_) => 128,
        };
        let mut prefix = match prefix {
            Some(value) => value.trim().parse::<u8>().ok().filter(|value| *value <= max)?,
            None => max,
        };
        if let IpAddr::V6(v6) = network {
            if let Some(v4) = v6.to_ipv4_mapped() {
                if prefix >= 96 {
                    network = IpAddr::V4(v4);
                    prefix -= 96;
                }
            }
        }
        Some(Self { network, prefix })
    }

    /// True when `ip` belongs to this address or network.
    pub fn contains(&self, ip: IpAddr) -> bool {
        let ip = normalize_addr(ip);
        match (self.network, ip) {
            (IpAddr::V4(network), IpAddr::V4(ip)) => {
                mask_v4(network, self.prefix) == mask_v4(ip, self.prefix)
            }
            (IpAddr::V6(network), IpAddr::V6(ip)) => {
                mask_v6(network, self.prefix) == mask_v6(ip, self.prefix)
            }
            _ => false,
        }
    }

    /// `0.0.0.0/0` and `::/0`: dropped from the whitelist so a typo never disables anti-bot.
    pub fn is_unspecified(&self) -> bool {
        self.prefix == 0
            && match self.network {
                IpAddr::V4(v4) => v4.is_unspecified(),
                IpAddr::V6(v6) => v6.is_unspecified(),
            }
    }
}

impl FromStr for IpNet {
    type Err = ();

    fn from_str(entry: &str) -> Result<Self, Self::Err> {
        Self::parse(entry).ok_or(())
    }
}

fn mask_v4(ip: std::net::Ipv4Addr, prefix: u8) -> u32 {
    let bits = u32::from(ip);
    let mask = if prefix == 0 {
        0
    } else {
        u32::MAX << (32 - prefix)
    };
    bits & mask
}

fn mask_v6(ip: std::net::Ipv6Addr, prefix: u8) -> u128 {
    let bits = u128::from(ip);
    let mask = if prefix == 0 {
        0
    } else {
        u128::MAX << (128 - prefix)
    };
    bits & mask
}

/// Settings for the API's connection guard. Disabled by default.
#[derive(Clone, Debug)]
pub struct ConnectionLimits {
    pub enabled: bool,
    /// Sliding window for `max_connections_per_minute`.
    pub window: Duration,
    /// Maximum accepted connections per IP inside `window`; the next one blocks the IP.
    pub max_connections_per_minute: usize,
    /// Maximum simultaneous sessions per IP.
    pub max_sessions_per_ip: usize,
    /// How long a flooding IP stays blocked.
    pub block_duration: Duration,
    /// Addresses or CIDR networks that never trigger a check.
    pub whitelist: Vec<IpNet>,
}

impl ConnectionLimits {
    /// Disabled limits, for when the anti-bot module is turned off.
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            window: Duration::from_secs(60),
            max_connections_per_minute: 20,
            max_sessions_per_ip: 3,
            block_duration: Duration::from_secs(600),
            whitelist: Vec::new(),
        }
    }

    pub fn whitelisted(&self, ip: IpAddr) -> bool {
        let ip = normalize_addr(ip);
        self.whitelist.iter().any(|network| network.contains(ip))
    }
}

impl Default for ConnectionLimits {
    fn default() -> Self {
        Self::disabled()
    }
}

/// Result of the pre-login admission check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginVerdict {
    Allowed,
    /// The address is serving a temporary flood block.
    Blocked { retry_after: Duration },
    /// The address already has the allowed number of simultaneous sessions.
    TooManySessions { max: usize },
}

/// One rate-limit switch with its threshold.
#[derive(Clone, Copy, Debug)]
pub struct TrafficLimit {
    pub enabled: bool,
    pub max: usize,
    pub window: Duration,
}

impl TrafficLimit {
    pub const fn disabled() -> Self {
        Self {
            enabled: false,
            max: 0,
            window: Duration::from_secs(1),
        }
    }
}

/// Per-player traffic limits for chat, commands, packets and clicks.
#[derive(Clone, Copy, Debug)]
pub struct TrafficLimits {
    pub chat: TrafficLimit,
    pub commands: TrafficLimit,
    pub packets: TrafficLimit,
    pub clicks: TrafficLimit,
}

impl TrafficLimits {
    pub const fn disabled() -> Self {
        Self {
            chat: TrafficLimit::disabled(),
            commands: TrafficLimit::disabled(),
            packets: TrafficLimit::disabled(),
            clicks: TrafficLimit::disabled(),
        }
    }
}

impl Default for TrafficLimits {
    fn default() -> Self {
        Self::disabled()
    }
}

/// Result of a traffic check. Denied calls are counted in [`BlockStats`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckResult {
    Allowed,
    Denied { retry_after: Duration },
}

impl CheckResult {
    pub fn is_allowed(self) -> bool {
        matches!(self, Self::Allowed)
    }

    pub fn retry_after(self) -> Option<Duration> {
        match self {
            Self::Allowed => None,
            Self::Denied { retry_after } => Some(retry_after),
        }
    }
}

/// Cumulative counters of blocked actions since the process started.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BlockStats {
    pub connections: u64,
    pub logins: u64,
    pub chat: u64,
    pub commands: u64,
    pub packets: u64,
    pub clicks: u64,
}

impl BlockStats {
    pub fn total(self) -> u64 {
        self.connections + self.logins + self.chat + self.commands + self.packets + self.clicks
    }
}

#[derive(Debug, Default)]
struct BlockCounters {
    connections: AtomicU64,
    logins: AtomicU64,
    chat: AtomicU64,
    commands: AtomicU64,
    packets: AtomicU64,
    clicks: AtomicU64,
}

impl BlockCounters {
    fn snapshot(&self) -> BlockStats {
        BlockStats {
            connections: self.connections.load(Ordering::Relaxed),
            logins: self.logins.load(Ordering::Relaxed),
            chat: self.chat.load(Ordering::Relaxed),
            commands: self.commands.load(Ordering::Relaxed),
            packets: self.packets.load(Ordering::Relaxed),
            clicks: self.clicks.load(Ordering::Relaxed),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum TrafficScope {
    Chat,
    Command,
    Packet,
    Click,
}

#[derive(Debug)]
struct ConnectionState {
    limits: ConnectionLimits,
    hits: HashMap<IpAddr, VecDeque<Instant>>,
    blocked_until: HashMap<IpAddr, Instant>,
    active_sessions: HashMap<IpAddr, usize>,
    newly_blocked: Vec<IpAddr>,
}

impl ConnectionState {
    fn new() -> Self {
        Self {
            limits: ConnectionLimits::disabled(),
            hits: HashMap::new(),
            blocked_until: HashMap::new(),
            active_sessions: HashMap::new(),
            newly_blocked: Vec::new(),
        }
    }

    fn prune_blocks(&mut self, now: Instant) {
        self.blocked_until.retain(|_, until| *until > now);
    }
}

/// One physical click/interaction fires several Horizon interaction hooks (both hands, block and
/// item phases). Hooks of the same click arrive within the same tick, so the click gate reuses its
/// decision for this long instead of counting every hook call as a separate click.
const CLICK_DEBOUNCE: Duration = Duration::from_millis(50);

#[derive(Debug)]
struct TrafficState {
    limits: TrafficLimits,
    buckets: HashMap<(TrafficScope, u128), VecDeque<Instant>>,
    /// Last click-gate decision per player, used to collapse one interaction's hook fan-out.
    last_click: HashMap<u128, (Instant, CheckResult)>,
}

impl TrafficState {
    fn new() -> Self {
        Self {
            limits: TrafficLimits::disabled(),
            buckets: HashMap::new(),
            last_click: HashMap::new(),
        }
    }

    /// Returns `(verdict, fresh)`: `fresh` is true only when this call counted as a new click.
    fn check_click(&mut self, uuid: u128, now: Instant) -> (CheckResult, bool) {
        if let Some((at, result)) = self.last_click.get(&uuid) {
            if now.saturating_duration_since(*at) < CLICK_DEBOUNCE {
                return (*result, false);
            }
        }
        let result = self.check(TrafficScope::Click, uuid, now);
        self.last_click.insert(uuid, (now, result));
        (result, true)
    }

    fn check(&mut self, scope: TrafficScope, uuid: u128, now: Instant) -> CheckResult {
        let limit = match scope {
            TrafficScope::Chat => self.limits.chat,
            TrafficScope::Command => self.limits.commands,
            TrafficScope::Packet => self.limits.packets,
            TrafficScope::Click => self.limits.clicks,
        };
        if !limit.enabled || limit.max == 0 || limit.window.is_zero() {
            return CheckResult::Allowed;
        }
        let bucket = self.buckets.entry((scope, uuid)).or_default();
        while bucket
            .front()
            .is_some_and(|at| now.saturating_duration_since(*at) >= limit.window)
        {
            bucket.pop_front();
        }
        if bucket.len() >= limit.max {
            let retry_after = bucket
                .front()
                .map(|at| limit.window.saturating_sub(now.saturating_duration_since(*at)))
                .unwrap_or(limit.window);
            return CheckResult::Denied { retry_after };
        }
        bucket.push_back(now);
        CheckResult::Allowed
    }
}

/// Shared anti-bot and anti-spam state. Cheap enough to call from every hook.
#[derive(Debug)]
pub struct ProtectionChecks {
    connection: Mutex<ConnectionState>,
    traffic: Mutex<TrafficState>,
    stats: BlockCounters,
}

impl Default for ProtectionChecks {
    fn default() -> Self {
        Self::new()
    }
}

impl ProtectionChecks {
    pub fn new() -> Self {
        Self {
            connection: Mutex::new(ConnectionState::new()),
            traffic: Mutex::new(TrafficState::new()),
            stats: BlockCounters::default(),
        }
    }

    fn connection(&self) -> MutexGuard<'_, ConnectionState> {
        self.connection.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn traffic(&self) -> MutexGuard<'_, TrafficState> {
        self.traffic.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Installs the anti-bot limits and clears connection history. Sessions stay counted.
    pub fn configure_connection(&self, mut limits: ConnectionLimits) {
        limits.whitelist = limits
            .whitelist
            .into_iter()
            .filter(|network| !network.is_unspecified())
            .collect();
        let mut state = self.connection();
        state.limits = limits;
        state.hits.clear();
        state.blocked_until.clear();
        state.newly_blocked.clear();
    }

    /// Installs anti-grief rate limits and starts with empty buckets.
    pub fn configure_traffic(&self, limits: TrafficLimits) {
        let mut state = self.traffic();
        state.limits = limits;
        state.buckets.clear();
        state.last_click.clear();
    }

    /// Disables every check (used while the server is stopping).
    pub fn disable_all(&self) {
        self.configure_traffic(TrafficLimits::disabled());
        let mut state = self.connection();
        state.limits.enabled = false;
    }

    /// API check for a newly accepted TCP connection. Returns false when it must be closed.
    /// The first connection over the per-window limit adds the IP to the temporary block list.
    pub fn check_connection(&self, address: &str) -> bool {
        let Some(ip) = normalize_ip(address) else {
            return true;
        };
        let now = Instant::now();
        let mut state = self.connection();
        state.prune_blocks(now);
        if !state.limits.enabled || state.limits.whitelisted(ip) {
            return true;
        }
        if state.blocked_until.get(&ip).is_some_and(|until| *until > now) {
            self.stats.connections.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        let window = state.limits.window;
        let limit = state.limits.max_connections_per_minute;
        let exceeded = {
            let hits = state.hits.entry(ip).or_default();
            while hits
                .front()
                .is_some_and(|at| now.saturating_duration_since(*at) >= window)
            {
                hits.pop_front();
            }
            hits.push_back(now);
            limit > 0 && hits.len() > limit
        };
        if !exceeded {
            return true;
        }
        state.hits.remove(&ip);
        const MIN_BLOCK: Duration = Duration::from_secs(1);
        let duration = state.limits.block_duration.max(MIN_BLOCK);
        state.blocked_until.insert(ip, now + duration);
        state.newly_blocked.push(ip);
        self.stats.connections.fetch_add(1, Ordering::Relaxed);
        false
    }

    /// API check before a player finishes login: temporary block and simultaneous sessions per IP.
    pub fn check_login(&self, address: &str) -> LoginVerdict {
        let Some(ip) = normalize_ip(address) else {
            return LoginVerdict::Allowed;
        };
        let now = Instant::now();
        let mut state = self.connection();
        state.prune_blocks(now);
        if !state.limits.enabled || state.limits.whitelisted(ip) {
            return LoginVerdict::Allowed;
        }
        if let Some(until) = state.blocked_until.get(&ip).copied() {
            if until > now {
                self.stats.logins.fetch_add(1, Ordering::Relaxed);
                return LoginVerdict::Blocked {
                    retry_after: until.saturating_duration_since(now),
                };
            }
        }
        let max = state.limits.max_sessions_per_ip;
        let active = state.active_sessions.get(&ip).copied().unwrap_or(0);
        if max > 0 && active >= max {
            self.stats.logins.fetch_add(1, Ordering::Relaxed);
            return LoginVerdict::TooManySessions { max };
        }
        LoginVerdict::Allowed
    }

    /// Registers an opened session for its address; returns the new count for that IP.
    pub fn session_opened(&self, address: Option<&str>) -> usize {
        let Some(ip) = address.and_then(normalize_ip) else {
            return 0;
        };
        let mut state = self.connection();
        let count = state.active_sessions.entry(ip).or_insert(0);
        *count = count.saturating_add(1);
        *count
    }

    /// Removes a closed session from its address count.
    pub fn session_closed(&self, address: Option<&str>) {
        let Some(ip) = address.and_then(normalize_ip) else {
            return;
        };
        let mut state = self.connection();
        let remove = match state.active_sessions.get_mut(&ip) {
            Some(count) => {
                *count = count.saturating_sub(1);
                *count == 0
            }
            None => false,
        };
        if remove {
            state.active_sessions.remove(&ip);
        }
    }

    pub fn active_sessions_for(&self, address: &str) -> usize {
        let Some(ip) = normalize_ip(address) else {
            return 0;
        };
        self.connection()
            .active_sessions
            .get(&ip)
            .copied()
            .unwrap_or(0)
    }

    /// True when the address is serving a temporary flood block.
    pub fn is_blocked(&self, address: &str) -> bool {
        let Some(ip) = normalize_ip(address) else {
            return false;
        };
        let now = Instant::now();
        let mut state = self.connection();
        state.prune_blocks(now);
        state.blocked_until.get(&ip).is_some_and(|until| *until > now)
    }

    /// All addresses blocked right now.
    pub fn blocked_addresses(&self) -> Vec<IpAddr> {
        let now = Instant::now();
        let mut state = self.connection();
        state.prune_blocks(now);
        state.blocked_until.keys().copied().collect()
    }

    /// Addresses that entered a block since the last call (for logging from the server tick).
    pub fn take_newly_blocked(&self) -> Vec<IpAddr> {
        let mut state = self.connection();
        std::mem::take(&mut state.newly_blocked)
    }

    pub fn check_chat(&self, uuid: u128) -> CheckResult {
        let result = self
            .traffic()
            .check(TrafficScope::Chat, uuid, Instant::now());
        if !result.is_allowed() {
            self.stats.chat.fetch_add(1, Ordering::Relaxed);
        }
        result
    }

    pub fn check_command(&self, uuid: u128) -> CheckResult {
        let result = self
            .traffic()
            .check(TrafficScope::Command, uuid, Instant::now());
        if !result.is_allowed() {
            self.stats.commands.fetch_add(1, Ordering::Relaxed);
        }
        result
    }

    pub fn check_packet(&self, uuid: u128) -> CheckResult {
        let result = self
            .traffic()
            .check(TrafficScope::Packet, uuid, Instant::now());
        if !result.is_allowed() {
            self.stats.packets.fetch_add(1, Ordering::Relaxed);
        }
        result
    }

    pub fn check_click(&self, uuid: u128) -> CheckResult {
        let now = Instant::now();
        let (result, fresh) = self.traffic().check_click(uuid, now);
        if fresh && !result.is_allowed() {
            self.stats.clicks.fetch_add(1, Ordering::Relaxed);
        }
        result
    }

    /// Drops traffic buckets for a player who left.
    pub fn forget_player(&self, uuid: u128) {
        let mut state = self.traffic();
        state.buckets.retain(|(_, key), _| *key != uuid);
        state.last_click.remove(&uuid);
    }

    pub fn stats(&self) -> BlockStats {
        self.stats.snapshot()
    }
}
