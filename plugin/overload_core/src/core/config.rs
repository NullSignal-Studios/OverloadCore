//! `config/overload_core/config.toml`: one TOML file with a section per module.
//!
//! Horizon gives each mod its own folder under `config/`; a path outside it is refused. The file
//! lives at the mod-owned config path (`overload_core/config.toml`).
//!
//! [`load_or_create`] reads it through Horizon's config storage, writes the default file on first
//! start and falls back to defaults (without overwriting the broken file) when parsing fails.

use mod_api::{ConfigFileError, ConfigPath, ServerHost};
use serde::{Deserialize, Serialize};

/// Path inside Horizon's config root, owned by this mod (`config/overload_core/config.toml`).
pub const CONFIG_FILE: &str = "overload_core/config.toml";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OverloadConfig {
    /// Record module events into the SQLite audit log.
    pub log_events: bool,
    /// Default locale for console/logs/system messages and new players ("en" or "ru").
    pub locale: String,
    pub auth: AuthConfig,
    pub antibot: AntiBotConfig,
    pub antigrief: AntiGriefConfig,
    pub perms: PermsConfig,
    pub admin: AdminConfig,
    pub security: SecurityConfig,
    pub resourcepack: ResourcepackConfig,
    pub essentials: EssentialsConfig,
    pub protect: ProtectConfig,
    pub display: DisplayConfig,
    pub economy: EconomyConfig,
    pub menus: MenusConfig,
    pub shop: ShopConfig,
    pub auction: AuctionConfig,
    pub map: MapConfig,
    pub chat_filter: ChatFilterConfig,
    pub chat_translate: ChatTranslateConfig,
    pub ai_api: AiApiConfig,
    pub updates: UpdatesConfig,
    pub pregen: PregenConfig,
}

impl Default for OverloadConfig {
    fn default() -> Self {
        Self {
            log_events: true,
            locale: "en".into(),
            auth: AuthConfig::default(),
            antibot: AntiBotConfig::default(),
            antigrief: AntiGriefConfig::default(),
            perms: PermsConfig::default(),
            admin: AdminConfig::default(),
            security: SecurityConfig::default(),
            resourcepack: ResourcepackConfig::default(),
            essentials: EssentialsConfig::default(),
            protect: ProtectConfig::default(),
            display: DisplayConfig::default(),
            economy: EconomyConfig::default(),
            menus: MenusConfig::default(),
            shop: ShopConfig::default(),
            auction: AuctionConfig::default(),
            map: MapConfig::default(),
            chat_filter: ChatFilterConfig::default(),
            chat_translate: ChatTranslateConfig::default(),
            ai_api: AiApiConfig::default(),
            updates: UpdatesConfig::default(),
            pregen: PregenConfig::default(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MapConfig {
    /// Master switch for the 2D map module; disabled means no map tables, no renderer and no
    /// overlay endpoints data.
    pub enabled: bool,
    /// Minimum delay between render passes, in milliseconds.
    pub render_interval_ms: u64,
    /// Maximum dirty chunks re-rendered per pass (also bounded per tick).
    pub max_chunks_per_tick: usize,
    /// Include online players in `/api/v1/map/overlays`.
    pub show_players: bool,
    /// Hide players who have not completed `/login` from map overlays.
    pub hide_unauthenticated: bool,
    /// Default client zoom hint (1 = 16x16 blocks per tile).
    pub default_zoom: u8,
    /// Tile persistence backend; `"sqlite"` stores tiles in `map_tiles`.
    pub tile_storage: String,
    /// Batch size for `/map backfill` (existing chunks per pass).
    pub backfill_batch_size: usize,
    /// Built-in read-only web map server (independent from `ai_api`).
    pub web: MapWebConfig,
    /// Disk backfill settings.
    pub backfill: BackfillConfig,
}

impl Default for MapConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            render_interval_ms: 2000,
            max_chunks_per_tick: 2,
            show_players: true,
            hide_unauthenticated: true,
            default_zoom: 1,
            tile_storage: "sqlite".into(),
            backfill_batch_size: 8,
            web: MapWebConfig::default(),
            backfill: BackfillConfig::default(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MapWebConfig {
    /// Enable the embedded read-only web map (never starts when `map.enabled = false`).
    pub enabled: bool,
    /// Listen address for the standalone read-only web server (loopback by default; set
    /// `0.0.0.0:8088` explicitly to expose it on the LAN).
    pub bind: String,
    /// Optional public URL shown as a clickable link in `/map`.
    pub public_url: String,
    /// Browser auto-refresh interval, in seconds.
    pub refresh_seconds: u64,
}

impl Default for MapWebConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            bind: "127.0.0.1:8088".into(),
            public_url: String::new(),
            refresh_seconds: 3,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ChatFilterConfig {
    pub enabled: bool,
    /// `mask` (replace matched words), `block` (cancel the message) or `log_only` (audit only).
    pub mode: String,
    /// Players with this permission bypass the filter.
    pub bypass_permission: String,
    /// Blocked word stems (normalized: lowercase, repeated characters collapsed, leet substitutions).
    pub blocked_words: Vec<String>,
    /// Single character used to mask matched words in `mask` mode.
    pub mask_char: String,
}

impl Default for ChatFilterConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            mode: "mask".into(),
            bypass_permission: "overload.chat.filter_bypass".into(),
            blocked_words: [
                "хуй", "хуе", "хуё", "пизд", "бляд", "блят", "ебан", "ебат", "ебал", "ебу",
                "заеб", "наеб", "сука", "нахуй", "fuck", "shit", "bitch", "asshole", "cunt",
                "dick",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            mask_char: "*".into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ChatTranslateConfig {
    /// Translation is strictly disabled by default.
    pub enabled: bool,
    /// `none` (stub), `mock` (test adapter), `libretranslate` or `http` (plain HTTP endpoint).
    pub provider: String,
    /// Provider endpoint URL (for `libretranslate`/`http`; plain `http://` only).
    pub endpoint: String,
    /// Optional provider API key; masked in `ai_api` responses.
    pub api_key: String,
    /// Network timeout per translation request, in milliseconds.
    pub timeout_ms: u64,
    /// In-memory translation cache TTL, in seconds.
    pub cache_ttl_seconds: u64,
    /// Messages longer than this many characters are never sent to the translator.
    pub max_length: usize,
    /// Fallback language when neither `/lang` nor the client locale is available.
    pub default_lang: String,
}

impl Default for ChatTranslateConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: "none".into(),
            endpoint: String::new(),
            api_key: String::new(),
            timeout_ms: 800,
            cache_ttl_seconds: 86_400,
            max_length: 200,
            default_lang: "en".into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MenusConfig {
    /// Master switch for the `/menu` GUI hub and menu click handling.
    pub enabled: bool,
}

impl Default for MenusConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ShopConfig {
    /// Master switch for `/shop` and the server shop catalog.
    pub enabled: bool,
    /// Initial quantity selected in the buy window (buttons still change it 1..limit).
    pub buy_quantity: u32,
    /// Initial quantity selected in the sell window.
    pub sell_quantity: u32,
    /// Validate recipe chains via Horizon recipes and lower/disable arbitrage sales automatically.
    pub auto_fix_arbitrage: bool,
    /// Optional shop transaction tax in percent (`0.0` disables it): added to buys, withheld from sales.
    pub tax_percent: f64,
    /// Legacy catalog from older configs; the catalog now lives in `config/overload_core/shop.toml`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub categories: Vec<ShopCategoryConfig>,
}

impl Default for ShopConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            buy_quantity: 1,
            sell_quantity: 1,
            auto_fix_arbitrage: true,
            tax_percent: 0.0,
            categories: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ShopCategoryConfig {
    /// Stable category id (used in menu state and logs).
    pub id: String,
    /// Category title shown in the menu and its gradient title.
    pub title: String,
    /// Item id shown as the category icon (`minecraft:stone`).
    pub icon: String,
    pub items: Vec<ShopItemConfig>,
}

impl Default for ShopCategoryConfig {
    fn default() -> Self {
        Self {
            id: String::new(),
            title: String::new(),
            icon: "minecraft:chest".into(),
            items: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ShopItemConfig {
    /// Item id (`minecraft:diamond`).
    pub id: String,
    /// Optional display name override; empty keeps the game's localized item name.
    pub name: String,
    /// Buy price in decimal currency units; `0.0` disables buying.
    pub buy_price: f64,
    /// Sell price in decimal currency units; `0.0` disables selling.
    pub sell_price: f64,
}

impl Default for ShopItemConfig {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            buy_price: 0.0,
            sell_price: 0.0,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AuctionConfig {
    /// Master switch for the player auction house (`/ah`).
    pub enabled: bool,
    /// Maximum simultaneous active lots per player.
    pub max_listings_per_player: usize,
    /// How long a lot stays active, in hours.
    pub listing_duration_hours: u64,
    /// Sale commission in percent, withheld from the seller's payout.
    pub tax_percent: f64,
    /// Minimum lot price in decimal currency units.
    pub min_price: f64,
    /// Maximum lot price in decimal currency units.
    pub max_price: f64,
}

impl Default for AuctionConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_listings_per_player: 5,
            listing_duration_hours: 48,
            tax_percent: 5.0,
            min_price: 1.0,
            max_price: 1_000_000.0,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AiApiConfig {
    /// Local HTTP control plane; disabled by default.
    pub enabled: bool,
    /// Loopback listen address. Non-loopback binds are refused.
    pub bind: String,
    /// Upper bound for `limit` in log/investigate queries.
    pub max_limit: usize,
    /// Bearer tokens with granular scopes (`read`, `investigate`, `config`, `actions`).
    pub tokens: Vec<AiApiTokenConfig>,
    /// "relaxed" or "strict".
    pub security_mode: String,
    pub enforce_scopes: bool,
    pub rate_limit_enabled: bool,
    pub audit_enabled: bool,
}

impl Default for AiApiConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            bind: "127.0.0.1:8787".into(),
            max_limit: 200,
            tokens: Vec::new(),
            security_mode: "strict".into(),
            enforce_scopes: true,
            rate_limit_enabled: true,
            audit_enabled: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AiApiTokenConfig {
    pub name: String,
    pub token: String,
    pub scopes: Vec<String>,
    /// Revoked tokens are rejected even if present in config.
    pub revoked: bool,
    /// Per-token rate limit (requests per minute). 0 = use ai_api.max_limit.
    pub rate_limit_per_minute: u64,
}

impl Default for AiApiTokenConfig {
    fn default() -> Self {
        Self {
            name: String::new(),
            token: String::new(),
            scopes: Vec::new(),
            revoked: false,
            rate_limit_per_minute: 60,
        }
    }
}



#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EconomyConfig {
    /// Master switch for economy commands and the wealth tax.
    pub enabled: bool,
    /// Currency word used after the amount when `currency_symbol` is empty.
    pub currency_name: String,
    /// Currency symbol shown before or after the amount.
    pub currency_symbol: String,
    /// Where the symbol goes: `"prefix"` (`$100.50`) or `"suffix"` (`100.50$`).
    pub symbol_position: String,
    /// Optional periodic wealth tax (strictly disabled by default).
    pub wealth_tax: WealthTaxConfig,
}

impl Default for EconomyConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            currency_name: "монет".into(),
            currency_symbol: "$".into(),
            symbol_position: "prefix".into(),
            wealth_tax: WealthTaxConfig::default(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WealthTaxConfig {
    /// Wealth tax is strictly disabled by default.
    pub enabled: bool,
    /// How often to check and charge accounts, in minutes.
    pub interval_minutes: u64,
    /// Players with this permission node are never taxed.
    pub exempt_permission: String,
    /// Thresholds: the highest tier whose `min_balance` is exceeded sets the percent of the balance.
    pub tiers: Vec<WealthTaxTier>,
}

impl Default for WealthTaxConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            interval_minutes: 60,
            exempt_permission: "overload.economy.tax_exempt".into(),
            tiers: vec![
                WealthTaxTier {
                    min_balance: 1000.0,
                    percent: 1.0,
                },
                WealthTaxTier {
                    min_balance: 10000.0,
                    percent: 2.5,
                },
                WealthTaxTier {
                    min_balance: 50000.0,
                    percent: 5.0,
                },
            ],
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WealthTaxTier {
    /// Balance threshold (decimal currency units) that must be exceeded for this tier.
    pub min_balance: f64,
    /// Percent of the whole balance charged when this tier applies.
    pub percent: f64,
}

impl Default for WealthTaxTier {
    fn default() -> Self {
        Self {
            min_balance: 0.0,
            percent: 0.0,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DisplayConfig {
    /// Master switch for Tab, sidebar and interactive chat formatting.
    pub enabled: bool,
    /// Placeholder refresh interval for Tab and sidebar, in milliseconds.
    pub update_interval_ms: u64,
    /// Show the configured Tab header/footer and player list names.
    pub tab_enabled: bool,
    pub tab_header: Vec<String>,
    pub tab_footer: Vec<String>,
    /// Tab list display name template; `%prefix% %player%` when the player has a prefix.
    pub tab_player_format: String,
    /// Show the per-player sidebar scoreboard.
    pub sidebar_enabled: bool,
    pub sidebar_title: String,
    pub sidebar_lines: Vec<String>,
    /// Format public chat with prefixes, clickable names and message placeholders.
    pub chat_enabled: bool,
    pub chat_format: String,
}

impl Default for DisplayConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            update_interval_ms: 1000,
            tab_enabled: true,
            tab_header: vec![
                "".into(),
                "<g:#FFB300:#FF6D00>&lOVERLOAD</g>".into(),
                "&#6B7280────────────────".into(),
                "&#6B7280Онлайн: &#E5E7EB%online%  &#6B7280•  &#6B7280TPS: &#E5E7EB%tps%".into(),
                "".into(),
            ],
            tab_footer: vec![
                "".into(),
                "&#6B7280Баланс: &#FFB300%balance%  &#6B7280•  &#6B7280Пинг: &#E5E7EB%ping%ms".into(),
                "".into(),
            ],
            tab_player_format: "%prefix% %player%".into(),
            sidebar_enabled: true,
            sidebar_title: "<g:#FFB300:#FF6D00>&lOVERLOAD</g>".into(),
            sidebar_lines: vec![
                "&#6B7280Игрок  &#E5E7EB%player%".into(),
                "&#6B7280Группа  %prefix% &#FFB300%group%".into(),
                "&#6B7280Баланс  &#FBBF24%balance%".into(),
                "&#6B7280Онлайн  &#E5E7EB%online%".into(),
                "&#6B7280Мир  &#E5E7EB%world%".into(),
                "&#6B7280Координаты  &#E5E7EB%x%, %y%, %z%".into(),
                "&#6B7280overload.server".into(),
            ],
            chat_enabled: true,
            chat_format: "%prefix% &#E5E7EB%player% &#6B7280› &#F3F4F6%message%".into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProtectConfig {
    /// Log block changes, container operations and explosions into `co_logs`.
    pub enabled: bool,
    /// Rows older than this many days are removed when the module starts.
    pub retention_days: u64,
    /// Background writer flush interval; a batch also flushes as soon as it reaches 100 rows.
    pub batch_interval_ms: u64,
    /// Default radius for `/co lookup`, `/co rollback` and `/co restore`.
    pub default_radius: i32,
    /// Upper bound for any command radius.
    pub max_radius: i32,
}

impl Default for ProtectConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            retention_days: 14,
            batch_interval_ms: 500,
            default_radius: 10,
            max_radius: 50,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EssentialsConfig {
    /// Master switch for spawn, homes, warps, tpa and private messages.
    pub enabled: bool,
    /// Maximum homes per player unless the player has `overload.essentials.homes.unlimited`.
    pub max_homes: usize,
    /// How long a `/tpa` request stays active, in seconds.
    pub tpa_timeout_secs: u64,
    /// Cooldown between teleports, in seconds (`overload.essentials.cooldown.bypass` skips it).
    pub teleport_cooldown_secs: u64,
}

impl Default for EssentialsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_homes: 3,
            tpa_timeout_secs: 60,
            teleport_cooldown_secs: 5,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PermsConfig {
    /// Master switch for permission commands and default-group seeding.
    pub enabled: bool,
    /// Nicknames that pass every permission check (used to grant the first admin).
    pub bootstrap_admins: Vec<String>,
}

impl Default for PermsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            bootstrap_admins: Vec::new(),
        }
    }
}

/// Admin/break-glass role configuration (v1.3.0).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AdminConfig {
    /// Master switch for the admin module.
    pub enabled: bool,
    /// Explicit owner identifiers (player names or UUID strings). Owners are the only
    /// principals that may use break-glass / unrestricted bypass. No implicit bypass.
    pub owners: Vec<String>,
    /// Treat the server console/RCON as an owner (default false; must be explicit).
    pub console_owner: bool,
    /// Break-glass TTL in seconds (0 = disabled). Only owners may activate it.
    pub break_glass_ttl_secs: u64,
    /// Audit log destination: "sqlite" (default) or "file".
    pub audit_destination: String,
    /// Audit log file path when audit_destination = "file".
    pub audit_file: String,
    /// Mask secrets in audit arguments (passwords, tokens, api keys).
    pub mask_secrets: bool,
    /// "relaxed" or "strict".
    pub security_mode: String,
    pub enforce_roles: bool,
    pub require_break_glass: bool,
    pub audit_enabled: bool,
}

impl Default for AdminConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            owners: Vec::new(),
            console_owner: false,
            break_glass_ttl_secs: 300,
            audit_destination: "sqlite".into(),
            audit_file: "admin_audit.log".into(),
            mask_secrets: true,
            security_mode: "strict".into(),
            enforce_roles: true,
            require_break_glass: true,
            audit_enabled: true,
        }
    }
}

/// Optional security / step-up authentication configuration (v1.4.0).
/// Strictly opt-in: defaults keep everything relaxed and backward-compatible.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SecurityConfig {
    /// "relaxed" (default, all checks off) or "strict".
    pub mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub require_admin_sudo: Option<bool>,
    /// Sudo session TTL in seconds.
    pub admin_sudo_ttl_secs: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub require_totp_for_sudo: Option<bool>,
    /// Failed sudo attempts before lockout.
    pub sudo_lockout_attempts: u32,
    /// Lockout duration in seconds.
    pub sudo_lockout_secs: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enforce_strict_tool_scopes: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow_legacy_actions_override: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub require_https_mcp_non_loopback: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub redact_ip_in_audit: Option<bool>,
}

impl SecurityConfig {
    pub fn strict_mode(&self) -> bool {
        self.mode.eq_ignore_ascii_case("strict")
    }

    pub fn apply_mode(&mut self) {
        if self.strict_mode() {
            if self.require_admin_sudo.is_none() { self.require_admin_sudo = Some(true); }
            if self.require_totp_for_sudo.is_none() { self.require_totp_for_sudo = Some(false); }
            if self.enforce_strict_tool_scopes.is_none() { self.enforce_strict_tool_scopes = Some(true); }
            if self.allow_legacy_actions_override.is_none() { self.allow_legacy_actions_override = Some(false); }
            if self.require_https_mcp_non_loopback.is_none() { self.require_https_mcp_non_loopback = Some(true); }
            if self.redact_ip_in_audit.is_none() { self.redact_ip_in_audit = Some(true); }
        } else {
            if self.require_admin_sudo.is_none() { self.require_admin_sudo = Some(false); }
            if self.require_totp_for_sudo.is_none() { self.require_totp_for_sudo = Some(false); }
            if self.enforce_strict_tool_scopes.is_none() { self.enforce_strict_tool_scopes = Some(false); }
            if self.allow_legacy_actions_override.is_none() { self.allow_legacy_actions_override = Some(true); }
            if self.require_https_mcp_non_loopback.is_none() { self.require_https_mcp_non_loopback = Some(false); }
            if self.redact_ip_in_audit.is_none() { self.redact_ip_in_audit = Some(false); }
        }
    }

    pub fn eff_require_admin_sudo(&self) -> bool { self.require_admin_sudo.unwrap_or(self.strict_mode()) }
    pub fn eff_require_totp_for_sudo(&self) -> bool { self.require_totp_for_sudo.unwrap_or(false) }
    pub fn eff_enforce_strict_tool_scopes(&self) -> bool { self.enforce_strict_tool_scopes.unwrap_or(self.strict_mode()) }
    pub fn eff_allow_legacy_actions_override(&self) -> bool { self.allow_legacy_actions_override.unwrap_or(!self.strict_mode()) }
    pub fn eff_require_https_mcp_non_loopback(&self) -> bool { self.require_https_mcp_non_loopback.unwrap_or(self.strict_mode()) }
    pub fn eff_redact_ip_in_audit(&self) -> bool { self.redact_ip_in_audit.unwrap_or(self.strict_mode()) }
}

impl Default for SecurityConfig {
    fn default() -> Self {
        Self {
            mode: "relaxed".into(),
            require_admin_sudo: None,
            admin_sudo_ttl_secs: 600,
            require_totp_for_sudo: None,
            sudo_lockout_attempts: 3,
            sudo_lockout_secs: 900,
            enforce_strict_tool_scopes: None,
            allow_legacy_actions_override: None,
            require_https_mcp_non_loopback: None,
            redact_ip_in_audit: None,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ResourcepackConfig {
    pub enabled: bool,
    pub url: String,
    /// Optional local path used to compute SHA-1.
    pub local_path: String,
    pub version: String,
    pub required: bool,
    pub fallback_message: String,
    /// Optional SHA-1 override (hex, 40 chars).
    pub sha1: String,
    pub enforce_roles: bool,
}

impl Default for ResourcepackConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            url: String::new(),
            local_path: String::new(),
            version: "1.0.0".into(),
            required: false,
            fallback_message: "Resource pack failed to load; continuing without it.".into(),
            sha1: String::new(),
            enforce_roles: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AuthConfig {
    pub enabled: bool,
    /// An unauthenticated player is disconnected after this many seconds.
    pub login_timeout_secs: u64,
    pub min_password_len: usize,
    pub max_password_len: usize,
    /// Failed `/login` attempts allowed inside `failure_window_secs`.
    pub max_login_attempts: u32,
    pub failure_window_secs: u64,
    /// Temporary lockout after too many failed attempts.
    pub lockout_secs: u64,
    pub messages: AuthMessages,
}

impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            login_timeout_secs: 60,
            min_password_len: 6,
            max_password_len: 64,
            max_login_attempts: 5,
            failure_window_secs: 300,
            lockout_secs: 60,
            messages: AuthMessages::default(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AuthMessages {
    pub prompt_registered: String,
    pub prompt_register: String,
    pub already_authenticated: String,
    pub not_authenticated: String,
    pub not_registered: String,
    pub already_registered: String,
    pub password_mismatch: String,
    pub password_length: String,
    pub password_whitespace: String,
    pub password_same: String,
    pub register_ok: String,
    pub login_ok: String,
    pub login_failed: String,
    pub login_locked: String,
    pub changepass_ok: String,
    pub old_password_wrong: String,
    pub timeout: String,
    pub storage_error: String,
    pub player_only: String,
    pub usage: String,
}

impl Default for AuthMessages {
    fn default() -> Self {
        Self {
            prompt_registered: "Введите пароль: /login <пароль>".into(),
            prompt_register: "Вы ещё не зарегистрированы. Введите: /register <пароль> <пароль>".into(),
            already_authenticated: "Вы уже авторизованы.".into(),
            not_authenticated: "Сначала войдите в аккаунт: /login <пароль>".into(),
            not_registered: "Сначала зарегистрируйтесь: /register <пароль> <пароль>".into(),
            already_registered: "Вы уже зарегистрированы. Используйте /login <пароль>.".into(),
            password_mismatch: "Пароли не совпадают.".into(),
            password_length: "Длина пароля должна быть от {min} до {max} символов.".into(),
            password_whitespace: "Пароль не должен содержать пробелы.".into(),
            password_same: "Новый пароль должен отличаться от старого.".into(),
            register_ok: "Регистрация успешна. Добро пожаловать!".into(),
            login_ok: "Вход выполнен.".into(),
            login_failed: "Неверный пароль. Осталось попыток: {left}.".into(),
            login_locked: "Слишком много попыток входа. Повторите через {seconds} с.".into(),
            changepass_ok: "Пароль изменён.".into(),
            old_password_wrong: "Старый пароль неверен.".into(),
            timeout: "Время на вход истекло. Войдите снова.".into(),
            storage_error: "Ошибка хранилища авторизации. Сообщите администратору.".into(),
            player_only: "Команда доступна только игроку.".into(),
            usage: "Использование: /register <пароль> <пароль>, /login <пароль>, /changepass <старый> <новый>".into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AntiBotConfig {
    pub enabled: bool,
    /// Accepted connections per IP inside `window_secs`; the next one blocks the IP.
    pub max_connections_per_minute: usize,
    /// Maximum simultaneous sessions from one IP.
    pub max_sessions_per_ip: usize,
    /// Sliding window, in seconds, for connection counting.
    pub window_secs: u64,
    /// How long a flooding IP stays blocked, in seconds.
    pub block_duration_secs: u64,
    /// IP addresses or CIDR networks that bypass every anti-bot check.
    pub whitelist: Vec<String>,
    pub messages: AntiBotMessages,
}

/// Loopback and private LAN ranges: manual tests from this computer or the local network
/// cannot be locked out by the anti-bot flood limiter. Remove ranges you want to protect.
pub fn default_whitelist() -> Vec<String> {
    [
        "127.0.0.0/8",
        "::1",
        "10.0.0.0/8",
        "172.16.0.0/12",
        "192.168.0.0/16",
        "169.254.0.0/16",
        "fc00::/7",
        "fe80::/10",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

impl Default for AntiBotConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_connections_per_minute: 20,
            max_sessions_per_ip: 3,
            window_secs: 60,
            block_duration_secs: 600,
            whitelist: default_whitelist(),
            messages: AntiBotMessages::default(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AntiBotMessages {
    pub ip_blocked: String,
    pub too_many_sessions: String,
    pub flood_kick: String,
}

impl Default for AntiBotMessages {
    fn default() -> Self {
        Self {
            ip_blocked: "Ваш IP временно заблокирован из-за подозрительной активности. Попробуйте позже.".into(),
            too_many_sessions: "Слишком много одновременных подключений с вашего IP.".into(),
            flood_kick: "Подключение с вашего IP временно ограничено из-за флуда.".into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AntiGriefConfig {
    pub enabled: bool,
    pub chat: ChatLimitConfig,
    pub commands: CommandLimitConfig,
    pub packets: PacketLimitConfig,
    pub clicks: ClickLimitConfig,
}

impl Default for AntiGriefConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            chat: ChatLimitConfig::default(),
            commands: CommandLimitConfig::default(),
            packets: PacketLimitConfig::default(),
            clicks: ClickLimitConfig::default(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ChatLimitConfig {
    pub enabled: bool,
    pub max_messages: usize,
    pub window_secs: u64,
    pub message: String,
}

impl Default for ChatLimitConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_messages: 4,
            window_secs: 5,
            message: "Не спамьте в чат: подождите {seconds} с.".into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CommandLimitConfig {
    pub enabled: bool,
    pub max_commands: usize,
    pub window_secs: u64,
    pub message: String,
}

impl Default for CommandLimitConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_commands: 8,
            window_secs: 5,
            message: "Слишком много команд: подождите {seconds} с.".into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PacketLimitConfig {
    pub enabled: bool,
    pub max_packets_per_second: usize,
}

impl Default for PacketLimitConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_packets_per_second: 400,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ClickLimitConfig {
    pub enabled: bool,
    pub max_clicks_per_second: usize,
}

impl Default for ClickLimitConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_clicks_per_second: 12,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn security_defaults_relaxed() {
        let mut c = SecurityConfig::default();
        c.apply_mode();
        assert_eq!(c.mode, "relaxed");
        assert!(!c.eff_require_admin_sudo());
        assert!(!c.eff_enforce_strict_tool_scopes());
        assert!(c.eff_allow_legacy_actions_override());
        assert!(!c.eff_redact_ip_in_audit());
        assert!(!c.eff_require_https_mcp_non_loopback());
    }

    #[test]
    fn security_strict_preset_override() {
        let mut c = SecurityConfig {
            mode: "strict".into(),
            enforce_strict_tool_scopes: Some(false),
            ..SecurityConfig::default()
        };
        c.apply_mode();
        assert!(c.strict_mode());
        // explicit false overrides strict preset
        assert!(!c.eff_enforce_strict_tool_scopes());
        // unset fields get strict preset
        assert!(c.eff_redact_ip_in_audit());
    }
}

pub fn config_path() -> ConfigPath {
    ConfigPath::new(CONFIG_FILE).expect("static config file name")
}

/// Renders the config as TOML text (used when creating a default `config.toml`).
pub fn render(config: &OverloadConfig) -> Result<String, String> {
    let body = toml::to_string(config).map_err(|e| e.to_string())?;
    Ok(format!(
        "# OverloadCore configuration.\n\
         # Changes take effect after a server restart.\n\n{body}"
    ))
}

/// Writes the full config through Horizon's config file storage.
pub fn save(host: &dyn ServerHost, config: &OverloadConfig) -> Result<(), String> {
    let text = render(config)?;
    host.config_files()
        .write(&config_path(), text.as_bytes())
        .map_err(|e| format!("config/{CONFIG_FILE}: {e}"))
}

/// Outcome of reading `config/overload_core/config.toml` at server start.
#[derive(Debug)]
pub enum LoadResult {
    Loaded(OverloadConfig),
    /// The file did not exist; defaults are active and were written (or attempted).
    Created {
        config: OverloadConfig,
        write_error: Option<String>,
    },
    /// The file exists but could not be parsed; defaults are active and the file was left untouched.
    Fallback { config: OverloadConfig, error: String },
}

pub fn load_or_create(host: &dyn ServerHost) -> LoadResult {
    match host.config_files().read(&config_path()) {
        Ok(bytes) => match std::str::from_utf8(&bytes) {
            Ok(text) => match toml::from_str::<OverloadConfig>(text) {
                Ok(config) => LoadResult::Loaded(config),
                Err(error) => LoadResult::Fallback {
                    config: OverloadConfig::default(),
                    error: format!("config/{CONFIG_FILE}: {error}"),
                },
            },
            Err(error) => LoadResult::Fallback {
                config: OverloadConfig::default(),
                error: format!("config/{CONFIG_FILE}: invalid UTF-8 ({error})"),
            },
        },
        Err(ConfigFileError::NotFound) => {
            let config = OverloadConfig::default();
            let write_error = save(host, &config).err();
            LoadResult::Created {
                config,
                write_error,
            }
        }
        Err(error) => LoadResult::Fallback {
            config: OverloadConfig::default(),
            error: format!("config/{CONFIG_FILE}: {error}"),
        },
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UpdatesConfig {
    /// Enable background update checks against GitHub Releases.
    pub check_enabled: bool,
    /// GitHub repository in `owner/name` form.
    pub repo: String,
    /// Release channel: `stable` or `prerelease`.
    pub channel: String,
    /// Interval between checks, in hours.
    pub check_interval_hours: u64,
    /// Notify admins with `overload.admin.update` on join when an update is available.
    pub notify_admins_on_join: bool,
}

impl Default for UpdatesConfig {
    fn default() -> Self {
        Self {
            check_enabled: true,
            repo: "djaleeecx/OverloadCore".into(),
            channel: "stable".into(),
            check_interval_hours: 12,
            notify_admins_on_join: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BackfillConfig {
    pub batch_size: usize,
    pub min_tps_threshold: f64,
    pub pause_if_players_online: bool,
    pub force_load_batch_size: usize,
    pub force_load_max_radius: i32,
    pub force_load_enabled: bool,
    pub pause_when_players_online: bool,
}

impl Default for BackfillConfig {
    fn default() -> Self {
        Self {
            batch_size: 4,
            min_tps_threshold: 15.0,
            pause_if_players_online: false,
            force_load_batch_size: 3,
            force_load_max_radius: 64,
            force_load_enabled: false,
            pause_when_players_online: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PregenConfig {
    pub enabled: bool,
    pub max_chunks_per_tick: usize,
    pub pause_tps_threshold: f64,
    pub pause_if_players_online: bool,
    pub shape_default: String,
}

impl Default for PregenConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_chunks_per_tick: 4,
            pause_tps_threshold: 15.0,
            pause_if_players_online: false,
            shape_default: "square".into(),
        }
    }
}
