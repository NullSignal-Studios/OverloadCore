//! Display module: Tab header/footer and player list names, per-player sidebar scoreboard and
//! interactive public chat with legacy `&` colours, hover/click events and message placeholders.
//!
//! All values come from `OverloadAPI` caches (sessions, permissions, economy) plus a small
//! per-refresh world snapshot; Tab and sidebar are pushed once per `update_interval_ms`, not
//! every tick.

use std::{
    collections::{HashMap, HashSet},
    sync::{LazyLock, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use mod_api::{
    Command, CommandSource, Flow, RegisterCommandsEvent, RunModCommandEvent, ServerChatEvent,
    ServerHost, Sidebar, SidebarLine, Text, TextHover,
    text::{TextClick, TextStyle},
};

use crate::{
    api::{
        OverloadAPI,
        text::{colored, plain},
    },
    core::{
        config::{DisplayConfig, LoadResult, OverloadConfig},
        module::OverloadModule,
    },
};

const PERM_ADMIN: &str = "overload.display.admin";
const MAX_SIDEBAR_LINES: usize = 15;

struct DisplayState {
    config: DisplayConfig,
    next_update: Instant,
    known_players: HashSet<u128>,
    /// Last Tab list display name sent per player (None = vanilla name) to skip unchanged writes.
    last_list_names: HashMap<u128, Option<Text>>,
    /// Players who hid their own sidebar with `/sb`.
    sidebar_hidden: HashSet<u128>,
}

impl Default for DisplayState {
    fn default() -> Self {
        Self {
            config: DisplayConfig::default(),
            next_update: Instant::now(),
            known_players: HashSet::new(),
            last_list_names: HashMap::new(),
            sidebar_hidden: HashSet::new(),
        }
    }
}

static STATE: LazyLock<Mutex<DisplayState>> =
    LazyLock::new(|| Mutex::new(DisplayState::default()));

fn state() -> MutexGuard<'static, DisplayState> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn interval_of(config: &DisplayConfig) -> Duration {
    Duration::from_millis(config.update_interval_ms.clamp(100, 60_000))
}

fn green(message: impl Into<String>) -> Text {
    colored(message, "green")
}

fn red(message: impl Into<String>) -> Text {
    colored(message, "red")
}

fn yellow(message: impl Into<String>) -> Text {
    colored(message, "yellow")
}

fn pretty_item_name(id: &str) -> String {
    let path = id.split_once(':').map_or(id, |(_, path)| path);
    let mut out = String::new();
    for word in path.split('_') {
        if word.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            out.extend(first.to_uppercase());
            out.extend(chars);
        }
    }
    if out.is_empty() {
        id.to_owned()
    } else {
        out
    }
}

fn item_display_name(host: &dyn ServerHost, stack: &mod_api::ItemStack) -> String {
    if let Some(custom) = stack
        .display_name_plain(host)
        .filter(|name| !name.trim().is_empty())
    {
        return custom;
    }
    let id = stack.item().id(host);
    let (namespace, path) = id.split_once(':').unwrap_or(("minecraft", id.as_str()));
    host.translate(&format!("block.{namespace}.{path}"))
        .or_else(|| host.translate(&format!("item.{namespace}.{path}")))
        .unwrap_or_else(|| pretty_item_name(&id))
}

fn short_world(dimension: &str) -> String {
    dimension
        .strip_prefix("minecraft:")
        .unwrap_or(dimension)
        .to_owned()
}

#[derive(Clone)]
struct HeldItem {
    id: String,
    name: String,
    count: u32,
}

struct PlayerContext {
    name: String,
    prefix: String,
    group: String,
    balance: String,
    online: usize,
    tps: String,
    ping: String,
    world: String,
    world_full: String,
    x: i32,
    y: i32,
    z: i32,
    held: Option<HeldItem>,
    raw_message: String,
}

fn server_stats(api: &OverloadAPI, host: &dyn ServerHost) -> (usize, String) {
    let online = api
        .sessions()
        .all()
        .into_iter()
        .filter(|session| session.authenticated)
        .count();
    let (rate, mspt) = host.tick_stats();
    let rate = if rate.is_finite() && rate > 0.0 {
        rate
    } else {
        20.0
    };
    let rate = f64::from(rate);
    let tps = if mspt.is_finite() && mspt > 0.0 {
        rate.min(1000.0 / mspt)
    } else {
        rate
    };
    let tps = if tps.is_finite() { tps.max(0.0) } else { 0.0 };
    (online, format!("{tps:.1}"))
}

fn held_item(host: &dyn ServerHost, player: mod_api::PlayerRef) -> Option<HeldItem> {
    let selected = player.selected_slot(host)? as u32;
    let slots = player.inventory_slots(host)?;
    let (_, stack) = slots.into_iter().find(|(slot, _)| *slot == selected)?;
    Some(HeldItem {
        id: stack.item().id(host),
        name: item_display_name(host, &stack),
        count: stack.count(),
    })
}

fn build_context(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    uuid: u128,
    name: &str,
    online: usize,
    tps: &str,
) -> Option<PlayerContext> {
    let player = host.player(uuid)?;
    let position = player.entity().position(host);
    let world_full = player
        .dimension(host)
        .map(|dimension| dimension.to_string())
        .unwrap_or_else(|| "minecraft:overworld".to_owned());
    let (x, y, z) = position
        .map(|position| {
            (
                position[0].floor() as i32,
                position[1].floor() as i32,
                position[2].floor() as i32,
            )
        })
        .unwrap_or((0, 0, 0));
    let name = if name.trim().is_empty() {
        player
            .name(host)
            .unwrap_or_else(|| format!("{uuid:032x}"))
    } else {
        name.to_owned()
    };
    let prefix = api
        .get_prefix(uuid)
        .map(|prefix| prefix.trim().to_owned())
        .filter(|prefix| !prefix.is_empty())
        .unwrap_or_default();
    let group = api
        .get_primary_group(uuid)
        .unwrap_or_else(|| "default".to_owned());
    let ping = player.latency(host).unwrap_or(0).max(0);
    Some(PlayerContext {
        name,
        prefix,
        group,
        balance: api.format_balance(api.get_balance(uuid)),
        online,
        tps: tps.to_owned(),
        ping: ping.to_string(),
        world: short_world(&world_full),
        world_full,
        x,
        y,
        z,
        held: held_item(host, player),
        raw_message: String::new(),
    })
}

// --- legacy formatting and rich components ------------------------------------------------

fn legacy_color_name(code: char) -> &'static str {
    match code.to_ascii_lowercase() {
        '0' => "black",
        '1' => "dark_blue",
        '2' => "dark_green",
        '3' => "dark_aqua",
        '4' => "dark_red",
        '5' => "dark_purple",
        '6' => "gold",
        '7' => "gray",
        '8' => "dark_gray",
        '9' => "blue",
        'a' => "green",
        'b' => "aqua",
        'c' => "red",
        'd' => "light_purple",
        'e' => "yellow",
        _ => "white",
    }
}

fn is_legacy_code(code: char) -> bool {
    matches!(
        code.to_ascii_lowercase(),
        '0'..='9' | 'a'..='f' | 'k' | 'l' | 'm' | 'n' | 'o' | 'r'
    )
}

fn reset_decorations(style: &mut TextStyle) {
    style.bold = None;
    style.italic = None;
    style.underlined = None;
    style.strikethrough = None;
    style.obfuscated = None;
}

fn apply_legacy_code(code: char, style: &mut TextStyle) {
    match code.to_ascii_lowercase() {
        '0'..='9' | 'a'..='f' => {
            style.color = Some(legacy_color_name(code).to_owned());
            reset_decorations(style);
        }
        'l' => style.bold = Some(true),
        'o' => style.italic = Some(true),
        'n' => style.underlined = Some(true),
        'm' => style.strikethrough = Some(true),
        'k' => style.obfuscated = Some(true),
        'r' => *style = TextStyle::default(),
        _ => {}
    }
}

fn push_styled(out: &mut Text, text: &str, style: &TextStyle) {
    if text.is_empty() {
        return;
    }
    out.children
        .push(Text::literal(text).with_style(style.clone()));
}

/// Parses `&0`..`&f`, `&k`..`&o`, `&r` and `&#RRGGBB` into styled runs appended to `out`.
fn append_legacy(input: &str, style: &mut TextStyle, out: &mut Text) {
    let chars: Vec<char> = input.chars().collect();
    let mut buf = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '&' && i + 1 < chars.len() {
            let next = chars[i + 1];
            if next == '#' && i + 8 <= chars.len() {
                let hex: String = chars[i + 2..i + 8].iter().collect();
                if hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
                    push_styled(out, &buf, style);
                    buf.clear();
                    style.color = Some(format!("#{}", hex.to_ascii_lowercase()));
                    reset_decorations(style);
                    i += 8;
                    continue;
                }
            }
            if is_legacy_code(next) {
                push_styled(out, &buf, style);
                buf.clear();
                apply_legacy_code(next, style);
                i += 2;
                continue;
            }
        }
        buf.push(chars[i]);
        i += 1;
    }
    push_styled(out, &buf, style);
}

fn parse_legacy(input: &str) -> Text {
    let mut out = Text::literal("");
    let mut style = TextStyle::default();
    append_legacy(input, &mut style, &mut out);
    out
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RenderMode {
    Tab,
    Chat,
}

fn placeholder_value(key: &str, ctx: &PlayerContext) -> Option<String> {
    match key {
        "player" => Some(ctx.name.clone()),
        "prefix" => Some(ctx.prefix.clone()),
        "group" => Some(ctx.group.clone()),
        "balance" => Some(ctx.balance.clone()),
        "online" => Some(ctx.online.to_string()),
        "tps" => Some(ctx.tps.clone()),
        "ping" => Some(ctx.ping.clone()),
        "world" => Some(ctx.world.clone()),
        "x" => Some(ctx.x.to_string()),
        "y" => Some(ctx.y.to_string()),
        "z" => Some(ctx.z.to_string()),
        _ => None,
    }
}

fn player_hover(ctx: &PlayerContext) -> Text {
    parse_legacy(&format!(
        "&7Группа: &f{}\n&7Баланс: &e{}\n&7Написать в ЛС: &a/msg {} ",
        ctx.group, ctx.balance, ctx.name
    ))
}

fn emit_clickable_player(out: &mut Text, style: &TextStyle, ctx: &PlayerContext) {
    let mut style = style.clone();
    style.click = Some(TextClick::SuggestCommand(format!("/msg {} ", ctx.name)));
    style.hover = Some(TextHover::Text(Box::new(player_hover(ctx))));
    push_styled(out, &ctx.name, &style);
}

fn emit_coordinates(out: &mut Text, style: &TextStyle, ctx: &PlayerContext) {
    let mut style = style.clone();
    style.click = Some(TextClick::CopyToClipboard(format!(
        "{} {} {}",
        ctx.x, ctx.y, ctx.z
    )));
    style.hover = Some(TextHover::Text(Box::new(parse_legacy(&format!(
        "&7Координаты: &f{}, {}, {}\n&7Мир: &f{}\n&8Нажмите, чтобы скопировать",
        ctx.x, ctx.y, ctx.z, ctx.world_full
    )))));
    push_styled(
        out,
        &format!("({}, {}, {}, {})", ctx.x, ctx.y, ctx.z, ctx.world),
        &style,
    );
}

fn emit_item(out: &mut Text, style: &TextStyle, ctx: &PlayerContext) {
    match &ctx.held {
        Some(held) => {
            let mut style = style.clone();
            style.hover = Some(TextHover::Item {
                id: held.id.clone(),
                count: held.count,
                components: None,
            });
            let text = if held.count > 1 {
                format!("{} x{}", held.name, held.count)
            } else {
                held.name.clone()
            };
            push_styled(out, &text, &style);
        }
        None => {
            let mut style = style.clone();
            style.hover = Some(TextHover::Text(Box::new(parse_legacy(
                "&7В основной руке ничего нет",
            ))));
            push_styled(out, "пустая рука", &style);
        }
    }
}

fn emit_chat_message(
    out: &mut Text,
    base_style: &TextStyle,
    raw: &str,
    ctx: &PlayerContext,
) {
    let mut style = base_style.clone();
    let chars: Vec<char> = raw.chars().collect();
    let mut buf = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '[' {
            let close = chars[i + 1..]
                .iter()
                .take(12)
                .position(|ch| *ch == ']')
                .map(|offset| i + 1 + offset);
            if let Some(close) = close {
                let token: String = chars[i..=close]
                    .iter()
                    .collect::<String>()
                    .to_ascii_lowercase();
                let known = matches!(token.as_str(), "[pos]" | "[coords]" | "[bal]" | "[item]");
                if known {
                    append_legacy(&buf, &mut style, out);
                    buf.clear();
                    match token.as_str() {
                        "[pos]" | "[coords]" => emit_coordinates(out, &style, ctx),
                        "[bal]" => push_styled(out, &ctx.balance, &style),
                        "[item]" => emit_item(out, &style, ctx),
                        _ => {}
                    }
                    i = close + 1;
                    continue;
                }
            }
        }
        buf.push(chars[i]);
        i += 1;
    }
    append_legacy(&buf, &mut style, out);
}

/// Renders a config template with `%placeholders%` and legacy `&` formatting. In chat mode
/// `%player%` becomes a clickable nick and `%message%` expands message placeholders.
fn render_template(template: &str, ctx: &PlayerContext, mode: RenderMode) -> Text {
    let mut out = Text::literal("");
    let mut style = TextStyle::default();
    let chars: Vec<char> = template.chars().collect();
    let mut literal = String::new();
    let mut i = 0;
    let mut skip_space = false;
    while i < chars.len() {
        if skip_space {
            skip_space = false;
            if chars[i] == ' ' {
                i += 1;
                continue;
            }
        }
        if chars[i] == '%' {
            if let Some(close) = (i + 1..chars.len()).find(|&index| chars[index] == '%') {
                let key: String = chars[i + 1..close].iter().collect::<String>().to_ascii_lowercase();
                if placeholder_value(&key, ctx).is_some() || key == "message" {
                    append_legacy(&literal, &mut style, &mut out);
                    literal.clear();
                    match key.as_str() {
                        "player" if mode == RenderMode::Chat => {
                            emit_clickable_player(&mut out, &style, ctx)
                        }
                        "message" if mode == RenderMode::Chat => {
                            emit_chat_message(&mut out, &style, &ctx.raw_message, ctx)
                        }
                        "prefix" => {
                            if ctx.prefix.is_empty() {
                                skip_space = true;
                            } else {
                                let mut prefix_style = style.clone();
                                append_legacy(&ctx.prefix, &mut prefix_style, &mut out);
                            }
                        }
                        _ => {
                            if let Some(value) = placeholder_value(&key, ctx) {
                                push_styled(&mut out, &value, &style);
                            }
                        }
                    }
                    i = close + 1;
                    continue;
                }
            }
        }
        literal.push(chars[i]);
        i += 1;
    }
    append_legacy(&literal, &mut style, &mut out);
    out
}

fn render_lines(lines: &[String], ctx: &PlayerContext, mode: RenderMode) -> Text {
    let mut out = Text::literal("");
    for (index, line) in lines.iter().enumerate() {
        if index > 0 {
            out.children.push(Text::literal("\n"));
        }
        out.children.push(render_template(line, ctx, mode));
    }
    out
}

fn non_empty_line(text: Text) -> Text {
    if text.plain().trim().is_empty() {
        Text::literal(" ")
    } else {
        text
    }
}

fn build_sidebar(config: &DisplayConfig, ctx: &PlayerContext) -> Sidebar {
    let title = non_empty_line(render_template(&config.sidebar_title, ctx, RenderMode::Tab));
    let lines = config
        .sidebar_lines
        .iter()
        .take(MAX_SIDEBAR_LINES)
        .map(|line| {
            let text = non_empty_line(render_template(line, ctx, RenderMode::Tab));
            SidebarLine::new(text, None)
        })
        .collect();
    Sidebar::new(title, lines)
}

fn build_tab_name(config: &DisplayConfig, ctx: &PlayerContext) -> Option<Text> {
    if ctx.prefix.trim().is_empty() {
        return None;
    }
    let name = render_template(&config.tab_player_format, ctx, RenderMode::Tab);
    if name.plain().trim().is_empty() {
        None
    } else {
        Some(name)
    }
}

// --- refresh loop --------------------------------------------------------------------------

fn refresh_online(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    config: &DisplayConfig,
    hidden: &HashSet<u128>,
) {
    if !config.enabled {
        return;
    }
    let sessions = api.sessions().all();
    let (online, tps) = server_stats(api, host);
    for session in &sessions {
        let Some(player) = host.player(session.uuid) else {
            continue;
        };
        let Some(ctx) = build_context(host, api, session.uuid, &session.name, online, &tps) else {
            continue;
        };
        if config.tab_enabled {
            let header = render_lines(&config.tab_header, &ctx, RenderMode::Tab);
            let footer = render_lines(&config.tab_footer, &ctx, RenderMode::Tab);
            let _ = player.tab_list(host, &header, &footer);

            let desired = build_tab_name(config, &ctx);
            let unchanged = {
                let state = state();
                state.last_list_names.get(&session.uuid) == Some(&desired)
            };
            if !unchanged && player.set_list_name(host, desired.clone()).is_ok() {
                state().last_list_names.insert(session.uuid, desired);
            }
        }
        if config.sidebar_enabled && !hidden.contains(&session.uuid) {
            let sidebar = build_sidebar(config, &ctx);
            let _ = player.set_sidebar(host, Some(sidebar));
        }
    }
}

fn clear_tab_for_online(host: &mut dyn ServerHost, api: &OverloadAPI) {
    let empty = Text::literal("");
    for session in api.sessions().all() {
        if let Some(player) = host.player(session.uuid) {
            let _ = player.tab_list(host, &empty, &empty);
            let _ = player.set_list_name(host, None);
        }
    }
}

fn clear_sidebar_for_online(host: &mut dyn ServerHost, api: &OverloadAPI) {
    for session in api.sessions().all() {
        if let Some(player) = host.player(session.uuid) {
            let _ = player.set_sidebar(host, None);
        }
    }
}

pub struct DisplayModule;

pub static DISPLAY: DisplayModule = DisplayModule;

impl OverloadModule for DisplayModule {
    fn name(&self) -> &'static str {
        "display"
    }

    fn on_enable(&self, _api: &OverloadAPI, config: &OverloadConfig) -> Result<(), String> {
        let mut state = state();
        state.config = config.display.clone();
        state.next_update = Instant::now();
        state.known_players.clear();
        state.last_list_names.clear();
        state.sidebar_hidden.clear();
        Ok(())
    }

    fn on_disable(&self, _api: &OverloadAPI) {
        let mut state = state();
        state.known_players.clear();
        state.last_list_names.clear();
        state.next_update = Instant::now();
    }

    fn on_tick(
        &self,
        host: &mut dyn ServerHost,
        api: &OverloadAPI,
        _config: &OverloadConfig,
    ) {
        let sessions = api.sessions().all();
        let current: HashSet<u128> = sessions.iter().map(|session| session.uuid).collect();
        let (config, hidden) = {
            let mut state = state();
            if !state.config.enabled {
                return;
            }
            let now = Instant::now();
            let new_player = current
                .iter()
                .any(|uuid| !state.known_players.contains(uuid));
            if now < state.next_update && !new_player {
                return;
            }
            state.next_update = now + interval_of(&state.config);
            state.known_players = current;
            let known = state.known_players.clone();
            state.last_list_names.retain(|uuid, _| known.contains(uuid));
            (state.config.clone(), state.sidebar_hidden.clone())
        };
        refresh_online(host, api, &config, &hidden);
    }
}

/// Formats public chat when `[display] chat_enabled` is on: prefix, clickable nick with hover,
/// `[pos]`/`[coords]`, `[bal]`, `[item]` and `&` colour codes.
///
/// Vanilla's player-chat decoration always wraps the event text with `<name> `, so the custom
/// format is sent as a server broadcast (everyone + server log) and the wrapped vanilla line is
/// cancelled instead of producing `<name> [VIP] name: message`.
pub fn on_chat(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    event: &mut ServerChatEvent<'_>,
) -> Flow {
    let config = {
        let state = state();
        if !state.config.enabled || !state.config.chat_enabled {
            return Flow::Continue;
        }
        state.config.clone()
    };
    let (online, tps) = server_stats(api, host);
    let Some(mut ctx) = build_context(host, api, event.player, event.username, online, &tps) else {
        return Flow::Continue;
    };
    ctx.raw_message = event.raw_text.to_owned();
    let formatted = render_template(&config.chat_format, &ctx, RenderMode::Chat);
    let _ = host.messages().broadcast(formatted);
    event.cancelled = true;
    Flow::Cancel
}

// --- commands ------------------------------------------------------------------------------

pub fn register_commands(event: &mut RegisterCommandsEvent<'_>) {
    event
        .commands
        .push(Command::new("sb").alias("sidebar").alias("scoreboard"));
    event.commands.push(Command::new("tab reload"));
    event.commands.push(Command::new("display reload"));
}

fn player_uuid(source: &CommandSource) -> Option<u128> {
    match source {
        CommandSource::Player { player, .. } => Some(player.uuid()),
        _ => None,
    }
}

fn can_admin(api: &OverloadAPI, source: &CommandSource) -> bool {
    match source {
        CommandSource::Console { .. } => true,
        CommandSource::Player { player, .. } => api.has_permission(player.uuid(), PERM_ADMIN),
        _ => false,
    }
}

pub fn run_mod_command(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    event: &mut RunModCommandEvent<'_>,
) -> Flow {
    let Some(root) = event.command.literals.first() else {
        return Flow::Continue;
    };
    let root = root.to_ascii_lowercase();
    let subcommand = event
        .command
        .literals
        .get(1)
        .map(|literal| literal.to_ascii_lowercase());
    let lines = match root.as_str() {
        "sb" | "sidebar" | "scoreboard" => cmd_sb(host, api, event.source),
        "tab" | "display" => match subcommand.as_deref() {
            Some("reload") => cmd_reload(host, api, event.source),
            _ => vec![plain("Использование: /tab reload или /display reload")],
        },
        _ => return Flow::Continue,
    };
    for line in lines {
        let _ = host.commands().feedback(line);
    }
    Flow::Cancel
}

fn cmd_sb(host: &mut dyn ServerHost, api: &OverloadAPI, source: &CommandSource) -> Vec<Text> {
    let Some(uuid) = player_uuid(source) else {
        return vec![red("Команда доступна только игроку.")];
    };
    let config = state().config.clone();
    if !config.enabled || !config.sidebar_enabled {
        return vec![yellow("Боковая панель отключена в конфигурации.")];
    }
    let hidden_now = {
        let mut state = state();
        if state.sidebar_hidden.contains(&uuid) {
            state.sidebar_hidden.remove(&uuid);
            false
        } else {
            state.sidebar_hidden.insert(uuid);
            true
        }
    };
    let Some(player) = host.player(uuid) else {
        return vec![red("Игрок не в сети.")];
    };
    if hidden_now {
        let _ = player.set_sidebar(host, None);
        vec![yellow("Боковая панель выключена.")]
    } else {
        let (online, tps) = server_stats(api, host);
        let name = api
            .sessions()
            .get(uuid)
            .map(|session| session.name)
            .unwrap_or_else(|| format!("{uuid:032x}"));
        if let Some(ctx) = build_context(host, api, uuid, &name, online, &tps) {
            let sidebar = build_sidebar(&config, &ctx);
            let _ = player.set_sidebar(host, Some(sidebar));
        }
        vec![green("Боковая панель включена.")]
    }
}

pub(crate) fn apply_reloaded_config(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    config: DisplayConfig,
) -> Vec<Text> {
    let old_sidebar = {
        let mut state = state();
        let old_sidebar = state.config.sidebar_enabled;
        state.config = config.clone();
        state.next_update = Instant::now();
        state.known_players.clear();
        state.last_list_names.clear();
        if !config.sidebar_enabled {
            state.sidebar_hidden.clear();
        }
        old_sidebar
    };
    if !config.enabled || !config.tab_enabled {
        clear_tab_for_online(host, api);
    }
    if !config.enabled || !config.sidebar_enabled {
        clear_sidebar_for_online(host, api);
    }
    let hidden = state().sidebar_hidden.clone();
    if config.enabled {
        refresh_online(host, api, &config, &hidden);
    }
    let mut lines = vec![green(format!(
        "Конфигурация display перечитана и применена: enabled={}, tab={}, sidebar={}, chat={}, interval={}мс.",
        config.enabled,
        config.tab_enabled,
        config.sidebar_enabled,
        config.chat_enabled,
        config.update_interval_ms
    ))];
    if old_sidebar && !config.sidebar_enabled {
        lines.push(yellow("Боковая панель отключена в конфигурации."));
    }
    lines
}

fn cmd_reload(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    source: &CommandSource,
) -> Vec<Text> {
    if !can_admin(api, source) {
        return vec![red(format!(
            "Недостаточно прав: нужно право {PERM_ADMIN}."
        ))];
    }
    match crate::core::config::load_or_create(host) {
        LoadResult::Loaded(config) => apply_reloaded_config(host, api, config.display),
        LoadResult::Created {
            config,
            write_error,
        } => {
            let mut lines = apply_reloaded_config(host, api, config.display);
            if let Some(error) = write_error {
                lines.push(yellow(format!(
                    "Файл конфигурации отсутствовал; применены значения по умолчанию (запись не удалась: {error})."
                )));
            }
            lines
        }
        LoadResult::Fallback { error, .. } => {
            vec![red(format!(
                "Не удалось перечитать config/overload_core/config.toml: {error}. Прежние шаблоны сохранены."
            ))]
        }
    }
}

/// Applies an already validated display config from the `ai_api` config PATCH hot reload.
pub(crate) fn apply_config_for_api(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    config: DisplayConfig,
) -> String {
    apply_reloaded_config(host, api, config)
        .into_iter()
        .map(|line| line.plain())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Re-reads `config.toml` and applies its `[display]` section for `/api/v1/tools/display_reload`.
pub(crate) fn reload_from_api(host: &mut dyn ServerHost, api: &OverloadAPI) -> Result<String, String> {
    match crate::core::config::load_or_create(host) {
        LoadResult::Loaded(config) => Ok(apply_config_for_api(host, api, config.display)),
        LoadResult::Created {
            config,
            write_error,
        } => {
            let mut message = apply_config_for_api(host, api, config.display);
            if let Some(error) = write_error {
                message.push_str(&format!(" (write failed: {error})"));
            }
            Ok(message)
        }
        LoadResult::Fallback { error, .. } => Err(error),
    }
}
