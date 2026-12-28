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
    Command, CommandSource, Flow, PlayerCommandsSentEvent, RegisterCommandsEvent,
    RunModCommandEvent, ServerChatEvent, ServerHost, Sidebar, SidebarLine, Suggestion,
    TabCompleteEvent, Text, TextHover,
    text::{TextClick, TextContent, TextStyle},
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
    modules::chat_translate::{self, Lookup},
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
    /// Chat messages waiting for background translations (delivery is polled every tick).
    pending_chat: Vec<PendingChat>,
}

impl Default for DisplayState {
    fn default() -> Self {
        Self {
            config: DisplayConfig::default(),
            next_update: Instant::now(),
            known_players: HashSet::new(),
            last_list_names: HashMap::new(),
            sidebar_hidden: HashSet::new(),
            pending_chat: Vec::new(),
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

#[derive(Clone)]
struct PlayerContext {
    uuid: u128,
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

struct PendingChat {
    ctx: PlayerContext,
    protected_text: String,
    originals: Vec<String>,
    source_lang: String,
    original_rendered: Text,
    pending: Vec<(String, Vec<u128>)>,
    deadline: Instant,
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
        uuid,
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

fn parse_hex_rgb(raw: &str) -> Option<(u8, u8, u8)> {
    let raw = raw.strip_prefix('#')?;
    if raw.len() != 6 || !raw.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return None;
    }
    Some((
        u8::from_str_radix(&raw[0..2], 16).ok()?,
        u8::from_str_radix(&raw[2..4], 16).ok()?,
        u8::from_str_radix(&raw[4..6], 16).ok()?,
    ))
}

/// Parses `<g:#RRGGBB:#RRGGBB>` starting at `start`; returns both endpoint colours and the tag
/// length in characters.
fn parse_gradient_open(chars: &[char], start: usize) -> Option<((u8, u8, u8), (u8, u8, u8), usize)> {
    if start + 4 > chars.len() {
        return None;
    }
    let prefix: String = chars[start..start + 4].iter().collect();
    if !prefix.eq_ignore_ascii_case("<g:#") {
        return None;
    }
    let mut index = start + 4;
    let mut first = String::from("#");
    for _ in 0..6 {
        let ch = *chars.get(index)?;
        if !ch.is_ascii_hexdigit() {
            return None;
        }
        first.push(ch);
        index += 1;
    }
    if *chars.get(index)? != ':' {
        return None;
    }
    index += 1;
    if *chars.get(index)? != '#' {
        return None;
    }
    index += 1;
    let mut second = String::from("#");
    for _ in 0..6 {
        let ch = *chars.get(index)?;
        if !ch.is_ascii_hexdigit() {
            return None;
        }
        second.push(ch);
        index += 1;
    }
    if *chars.get(index)? != '>' {
        return None;
    }
    index += 1;
    Some((
        parse_hex_rgb(&first)?,
        parse_hex_rgb(&second)?,
        index - start,
    ))
}

fn find_gradient_close(chars: &[char], from: usize) -> Option<usize> {
    if chars.len() < 4 {
        return None;
    }
    let mut index = from;
    while index + 4 <= chars.len() {
        if chars[index] == '<'
            && chars[index + 1] == '/'
            && chars[index + 2].eq_ignore_ascii_case(&'g')
            && chars[index + 3] == '>'
        {
            return Some(index);
        }
        index += 1;
    }
    None
}

fn gradient_color(start: (u8, u8, u8), end: (u8, u8, u8), index: usize, total: usize) -> String {
    let factor = if total <= 1 {
        0.0
    } else {
        index as f64 / (total - 1) as f64
    };
    let mix = |a: u8, b: u8| -> u8 {
        (f64::from(a) + (f64::from(b) - f64::from(a)) * factor).round() as u8
    };
    format!(
        "#{:02X}{:02X}{:02X}",
        mix(start.0, end.0),
        mix(start.1, end.1),
        mix(start.2, end.2)
    )
}

fn count_gradient_chars(text: &Text) -> usize {
    let own = match &text.content {
        TextContent::Literal(value) => value.chars().filter(|ch| *ch != '\n').count(),
        _ => 0,
    };
    own + text.children.iter().map(count_gradient_chars).sum::<usize>()
}

fn recolor_gradient(
    mut node: Text,
    start: (u8, u8, u8),
    end: (u8, u8, u8),
    cursor: &mut usize,
    total: usize,
) -> Text {
    let own_literal = match &node.content {
        TextContent::Literal(value) => Some(value.clone()),
        _ => None,
    };
    let mut children = Vec::new();
    if let Some(literal) = own_literal {
        node.content = TextContent::Literal(String::new());
        let base_style = node.style.clone();
        for ch in literal.chars() {
            if ch == '\n' {
                children.push(Text::literal("\n"));
                continue;
            }
            let mut style = base_style.clone();
            style.color = Some(gradient_color(start, end, *cursor, total));
            *cursor += 1;
            children.push(Text::literal(ch.to_string()).with_style(style));
        }
    }
    for child in node.children {
        children.push(recolor_gradient(child, start, end, cursor, total));
    }
    node.children = children;
    node
}

/// Recolours every visible character of an already rendered component tree with a per-character
/// gradient, preserving styles, click and hover metadata.
fn gradientize_text(text: Text, start: (u8, u8, u8), end: (u8, u8, u8)) -> Text {
    let total = count_gradient_chars(&text);
    let mut cursor = 0usize;
    recolor_gradient(text, start, end, &mut cursor, total)
}

fn style_with_color(base: &TextStyle, color: &str) -> TextStyle {
    let mut style = base.clone();
    style.color = Some(color.to_owned());
    style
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
    let click = TextClick::CopyToClipboard(format!("{} {} {}", ctx.x, ctx.y, ctx.z));
    let hover = TextHover::Text(Box::new(parse_legacy(&format!(
        "&7Мир: &f{}\n&8Кликните, чтобы скопировать",
        ctx.world_full
    ))));
    let mut bracket = style_with_color(style, "#6B7280");
    bracket.click = Some(click.clone());
    bracket.hover = Some(hover.clone());
    let mut accent = style_with_color(style, "#38BDF8");
    accent.click = Some(click);
    accent.hover = Some(hover);
    push_styled(out, "[", &bracket);
    push_styled(
        out,
        &format!("⌖ {}, {}, {}", ctx.x, ctx.y, ctx.z),
        &accent,
    );
    push_styled(out, "]", &bracket);
}

fn emit_balance(out: &mut Text, style: &TextStyle, ctx: &PlayerContext) {
    let bracket = style_with_color(style, "#6B7280");
    let value = style_with_color(style, "#FBBF24");
    push_styled(out, "[", &bracket);
    push_styled(out, &ctx.balance, &value);
    push_styled(out, "]", &bracket);
}

fn emit_item(out: &mut Text, style: &TextStyle, ctx: &PlayerContext) {
    let bracket = style_with_color(style, "#6B7280");
    match &ctx.held {
        Some(held) => {
            let hover = TextHover::Item {
                id: held.id.clone(),
                count: held.count,
                components: None,
            };
            let mut name_style = style_with_color(style, "#E5E7EB");
            name_style.hover = Some(hover.clone());
            let mut count_style = style_with_color(style, "#9CA3AF");
            count_style.hover = Some(hover);
            push_styled(out, "[", &bracket);
            push_styled(out, &held.name, &name_style);
            push_styled(out, " ", &name_style);
            push_styled(out, &format!("x{}", held.count), &count_style);
            push_styled(out, "]", &bracket);
        }
        None => {
            let mut empty_style = style_with_color(style, "#9CA3AF");
            empty_style.hover = Some(TextHover::Text(Box::new(parse_legacy(
                "&7В основной руке ничего нет",
            ))));
            push_styled(out, "[", &bracket);
            push_styled(out, "пустая рука", &empty_style);
            push_styled(out, "]", &bracket);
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
                        "[bal]" => emit_balance(out, &style, ctx),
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
        if chars[i] == '<' {
            if let Some((gradient_start, gradient_end, tag_len)) =
                parse_gradient_open(&chars, i)
            {
                let inner_start = i + tag_len;
                if let Some(close_start) = find_gradient_close(&chars, inner_start) {
                    append_legacy(&literal, &mut style, &mut out);
                    literal.clear();
                    let inner: String = chars[inner_start..close_start].iter().collect();
                    let rendered = render_template(&inner, ctx, mode);
                    out.children
                        .push(gradientize_text(rendered, gradient_start, gradient_end));
                    i = close_start + 4;
                    continue;
                }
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

pub fn is_enabled() -> bool {
    state().config.enabled
}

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
        state.pending_chat.clear();
        Ok(())
    }

    fn on_disable(&self, _api: &OverloadAPI) {
        let mut state = state();
        state.known_players.clear();
        state.last_list_names.clear();
        state.pending_chat.clear();
        state.next_update = Instant::now();
    }

    fn on_tick(
        &self,
        host: &mut dyn ServerHost,
        api: &OverloadAPI,
        _config: &OverloadConfig,
    ) {
        poll_pending_chat(host, api);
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
/// Pipeline: `chat_filter` runs first (mask/block/log_only, before any translation), then the
/// optional `chat_translate` stage groups recipients by unique target language, protects message
/// labels (`[pos]`, `[coords]`, `[bal]`, `[item]` -> `{0}`, `{1}`, ...), serves cached
/// translations and requests missing ones on background threads. Vanilla's `<name> ` wrapper is
/// cancelled and each recipient is messaged privately with the original or a translated variant
/// carrying a gray `[from]` marker with the original text on hover.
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
    let Some(ctx) = build_context(host, api, event.player, event.username, online, &tps) else {
        return Flow::Continue;
    };
    // 1. Chat filter before broadcasting and before translation.
    let filtered = crate::modules::chat_filter::process(
        host,
        api,
        event.player,
        event.username,
        event.raw_text,
    );
    if filtered.blocked {
        event.replies.push(crate::modules::chat_filter::blocked_message());
        event.cancelled = true;
        return Flow::Cancel;
    }
    let original_text = filtered.text;
    let original_rendered = render_chat_variant(&config, &ctx, &original_text, None);
    // 2. Optional translation and per-recipient delivery.
    deliver_chat(
        host,
        api,
        &config,
        &ctx,
        &original_text,
        original_rendered,
    );
    event.cancelled = true;
    Flow::Cancel
}

fn render_chat_variant(
    config: &DisplayConfig,
    base_ctx: &PlayerContext,
    raw_message: &str,
    marker: Option<(&str, &Text)>,
) -> Text {
    let mut ctx = base_ctx.clone();
    ctx.raw_message = raw_message.to_owned();
    let rendered = render_template(&config.chat_format, &ctx, RenderMode::Chat);
    match marker {
        Some((from, original)) => append_translation_marker(rendered, from, original),
        None => rendered,
    }
}

fn append_translation_marker(mut text: Text, from_lang: &str, original: &Text) -> Text {
    let mut hover = Text::literal(format!("Оригинал: {}", original.plain()));
    hover.style.color = Some("#E5E7EB".to_owned());
    let mut style = TextStyle::default();
    style.color = Some("#6B7280".to_owned());
    style.hover = Some(TextHover::Text(Box::new(hover)));
    text.children
        .push(Text::literal(format!(" [{from_lang}]")).with_style(style));
    text
}

fn send_chat_to(host: &mut dyn ServerHost, recipients: &[u128], text: Text) {
    for uuid in recipients {
        if let Some(player) = host.player(*uuid) {
            let _ = player.tell(host, text.clone());
        }
    }
}

fn deliver_chat(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    config: &DisplayConfig,
    ctx: &PlayerContext,
    original_text: &str,
    original_rendered: Text,
) {
    let sessions = api.sessions().all();
    let source_lang = chat_translate::source_language(api, ctx.uuid);
    let can_translate = chat_translate::pipeline_ready()
        && original_text.chars().count() <= chat_translate::max_length();
    let mut original_recipients: Vec<u128> = Vec::new();
    let mut translated_targets: Vec<(u128, Option<String>)> = Vec::new();
    if can_translate {
        for session in &sessions {
            let target = chat_translate::target_language(api, session.uuid);
            match &target {
                Some(lang) if !lang.eq_ignore_ascii_case(&source_lang) => {
                    translated_targets.push((session.uuid, target));
                }
                _ => original_recipients.push(session.uuid),
            }
        }
    } else {
        original_recipients = sessions.iter().map(|session| session.uuid).collect();
    }
    send_chat_to(host, &original_recipients, original_rendered.clone());
    api.logger()
        .info(host, format!("chat: {}", original_rendered.plain()));
    if translated_targets.is_empty() {
        return;
    }
    let groups = chat_translate::group_by_language(&translated_targets, &source_lang);
    if groups.is_empty() {
        return;
    }
    let (protected_text, originals) = chat_translate::protect_labels(original_text);
    let mut missing: Vec<String> = Vec::new();
    let mut pending: Vec<(String, Vec<u128>)> = Vec::new();
    for (lang, recipients) in groups {
        match chat_translate::lookup_translation(&protected_text, &lang) {
            Lookup::Hit(translated) => {
                let restored = chat_translate::restore_labels(&translated, &originals);
                let variant = render_chat_variant(
                    config,
                    ctx,
                    &restored,
                    Some((&source_lang, &original_rendered)),
                );
                send_chat_to(host, &recipients, variant);
            }
            Lookup::Failed => {
                send_chat_to(host, &recipients, original_rendered.clone());
            }
            Lookup::Miss | Lookup::Pending => {
                if !missing.iter().any(|existing| existing == &lang) {
                    missing.push(lang.clone());
                }
                pending.push((lang, recipients));
            }
        }
    }
    if pending.is_empty() {
        return;
    }
    if !missing.is_empty() {
        chat_translate::request_translations(
            protected_text.clone(),
            source_lang.clone(),
            missing,
        );
    }
    let deadline = Instant::now()
        + Duration::from_millis(chat_translate::timeout_ms().saturating_add(200).max(100));
    state().pending_chat.push(PendingChat {
        ctx: ctx.clone(),
        protected_text,
        originals,
        source_lang,
        original_rendered,
        pending,
        deadline,
    });
}

fn poll_pending_chat(host: &mut dyn ServerHost, api: &OverloadAPI) {
    let pending = {
        let mut state = state();
        if state.pending_chat.is_empty() {
            return;
        }
        std::mem::take(&mut state.pending_chat)
    };
    let config = {
        let state = state();
        state.config.clone()
    };
    let _ = api;
    let now = Instant::now();
    let mut keep = Vec::new();
    for item in pending {
        let PendingChat {
            ctx,
            protected_text,
            originals,
            source_lang,
            original_rendered,
            pending,
            deadline,
        } = item;
        let expired = now >= deadline;
        let mut waiting: Vec<(String, Vec<u128>)> = Vec::new();
        for (lang, recipients) in pending {
            match chat_translate::lookup_translation(&protected_text, &lang) {
                Lookup::Hit(translated) => {
                    let restored = chat_translate::restore_labels(&translated, &originals);
                    let variant = render_chat_variant(
                        &config,
                        &ctx,
                        &restored,
                        Some((&source_lang, &original_rendered)),
                    );
                    send_chat_to(host, &recipients, variant);
                }
                Lookup::Failed => {
                    send_chat_to(host, &recipients, original_rendered.clone());
                }
                Lookup::Miss | Lookup::Pending => {
                    if expired {
                        send_chat_to(host, &recipients, original_rendered.clone());
                    } else {
                        waiting.push((lang, recipients));
                    }
                }
            }
        }
        if !waiting.is_empty() {
            keep.push(PendingChat {
                ctx,
                protected_text,
                originals,
                source_lang,
                original_rendered,
                pending: waiting,
                deadline,
            });
        }
    }
    if !keep.is_empty() {
        state().pending_chat.extend(keep);
    }
}

// --- command tree filtering and completions ------------------------------------------------

/// Hides admin-only roots from players without the matching OverloadCore permission, and limits
/// unauthenticated players to auth commands. Tree resyncs after `/login` and permission
/// mutations are triggered by the auth and perms modules.
pub fn on_player_commands_sent(api: &OverloadAPI, event: &mut PlayerCommandsSentEvent<'_>) {
    let uuid = event.player;
    if api.sessions().get(uuid).is_some_and(|session| !session.authenticated) {
        event.names.retain(|name| {
            matches!(
                name.to_ascii_lowercase().as_str(),
                "register" | "reg" | "login" | "l" | "changepass" | "cp"
            )
        });
        return;
    }
    event.names.retain(|name| match name.to_ascii_lowercase().as_str() {
        "perm" => {
            crate::modules::perms::is_enabled() && api.has_permission(uuid, "overload.perm.admin")
        }
        "eco" => {
            crate::modules::economy::is_enabled()
                && api.has_permission(uuid, "overload.economy.admin")
        }
        "co" => {
            api.has_permission(uuid, "overload.protect.admin")
                || api.has_permission(uuid, "overload.protect.inspect")
                || api.has_permission(uuid, "overload.protect.lookup")
                || api.has_permission(uuid, "overload.protect.rollback")
        }
        "display" | "tab" => {
            is_enabled() && api.has_permission(uuid, "overload.display.admin")
        }
        "menu" | "hub" => {
            crate::modules::menus::is_enabled()
                && api.has_permission(uuid, "overload.menus.use")
        }
        "shop" => {
            crate::modules::shop::is_enabled()
                && (api.has_permission(uuid, "overload.shop.use")
                    || api.has_permission(uuid, "overload.shop.admin"))
        }
        "ah" => {
            crate::modules::auction::is_enabled()
                && (api.has_permission(uuid, "overload.auction.use")
                    || api.has_permission(uuid, "overload.auction.sell"))
        }
        "lang" => api.has_permission(uuid, "overload.chat.lang"),
        "map" => {
            crate::modules::map::is_enabled()
                && (api.has_permission(uuid, "overload.map.use")
                    || api.has_permission(uuid, "overload.map.privacy")
                    || api.has_permission(uuid, "overload.map.admin"))
        }
        "setspawn" => {
            crate::modules::essentials::is_enabled()
                && api.has_permission(uuid, "overload.essentials.setspawn")
        }
        "spawn" | "sethome" | "home" | "delhome" | "homes" | "warp" | "warps" | "tpa"
        | "tpaccept" | "tpdeny" | "msg" | "w" | "tell" => {
            crate::modules::essentials::is_enabled()
        }
        "setwarp" | "delwarp" => {
            crate::modules::essentials::is_enabled()
                && api.has_permission(uuid, "overload.essentials.warp.admin")
        }
        _ => true,
    });
}

fn add_completion(
    event: &mut TabCompleteEvent<'_>,
    range: (usize, usize),
    text: String,
    tooltip: &str,
) {
    if text.is_empty()
        || event
            .suggestions
            .iter()
            .any(|suggestion| suggestion.text.eq_ignore_ascii_case(&text))
    {
        return;
    }
    let mut suggestion = Suggestion::new(range, text);
    suggestion.tooltip = Some(tooltip.to_owned());
    event.suggestions.push(suggestion);
}

fn online_player_names(api: &OverloadAPI, exclude: Option<&str>) -> Vec<String> {
    let mut names: Vec<String> = api
        .sessions()
        .all()
        .into_iter()
        .map(|session| session.name)
        .filter(|name| exclude.is_none_or(|excluded| !name.eq_ignore_ascii_case(excluded)))
        .collect();
    names.sort_by_key(|name| name.to_ascii_lowercase());
    names.dedup_by(|left, right| left.eq_ignore_ascii_case(right));
    names
}

/// Server-side completion for custom word/query arguments (online players, homes, warps, groups
/// and `/co` query prefixes), so mobile and desktop clients get useful suggestions even where
/// Brigadier has no built-in parser. Suggestions carry a tooltip (the API has no command
/// description field; the registered usage string remains the command summary).
pub fn on_tab_complete(host: &mut dyn ServerHost, api: &OverloadAPI, event: &mut TabCompleteEvent<'_>) {
    let _ = host;
    let uuid = event.player;
    if !api.is_authenticated(uuid) {
        return;
    }
    let command = event.command.to_owned();
    let len = command.len();
    let end = event.range[1].min(len);
    if !command.is_char_boundary(end) {
        return;
    }
    // Greedy `text` arguments report the whole tail as their range; narrow completion replacement
    // to the token under the cursor so prefix words are kept by the client's range merge.
    let token_start = command[..end]
        .rfind(char::is_whitespace)
        .map(|index| index + 1)
        .unwrap_or(0);
    let range = (token_start, end);
    let partial = command[token_start..end].to_owned();
    let partial_lower = partial.to_ascii_lowercase();
    let before = &command[..token_start];
    let context: Vec<String> = before
        .split_whitespace()
        .map(|token| token.trim_start_matches('/').to_ascii_lowercase())
        .collect();
    let root = context.first().map(String::as_str);
    let self_name = api.sessions().get(uuid).map(|session| session.name);
    let mut candidates: Vec<(String, &'static str)> = Vec::new();
    let mut prefix_candidates = |items: Vec<String>, tooltip: &'static str, filter: bool| {
        for item in items {
            if !filter || partial_lower.is_empty() || item.to_ascii_lowercase().starts_with(&partial_lower) {
                candidates.push((item, tooltip));
            }
        }
    };

    match (root, context.len()) {
        (Some("menu" | "hub"), _) => {}
        (Some("map"), 1) => {
            if crate::modules::map::is_enabled() {
                if api.has_permission(uuid, "overload.map.use") {
                    prefix_candidates(
                        vec!["layers".to_owned()],
                        "Слои карты: маркеры и регионы",
                        true,
                    );
                }
                if api.has_permission(uuid, "overload.map.privacy") {
                    prefix_candidates(
                        vec!["hide".to_owned()],
                        "Скрыть себя на карте мира",
                        true,
                    );
                    prefix_candidates(
                        vec!["show".to_owned()],
                        "Показать себя на карте мира",
                        true,
                    );
                }
                if api.has_permission(uuid, "overload.map.admin") {
                    prefix_candidates(
                        vec!["render".to_owned()],
                        "Перерендерить текущий чанк",
                        true,
                    );
                }
            }
        }
        (Some("lang"), 1) => {
            if api.has_permission(uuid, "overload.chat.lang") {
                prefix_candidates(
                    ["auto", "off", "ru", "en", "sv", "uk", "de", "fr", "es", "pl"]
                        .into_iter()
                        .map(str::to_owned)
                        .collect(),
                    "Язык перевода сообщений",
                    true,
                );
            }
        }
        (Some("shop"), 1) => {
            if api.has_permission(uuid, "overload.shop.admin") {
                prefix_candidates(vec!["reload".to_owned()], "Перечитать каталог магазина", true);
            }
        }
        (Some("ah"), 1) => {
            if api.has_permission(uuid, "overload.auction.sell") {
                prefix_candidates(
                    vec!["sell".to_owned()],
                    "Выставить предмет из основной руки: /ah sell <цена>",
                    true,
                );
            }
            if api.has_permission(uuid, "overload.auction.use")
                || api.has_permission(uuid, "overload.auction.sell")
            {
                prefix_candidates(
                    vec!["cancel".to_owned()],
                    "Снять свой лот: /ah cancel <id>",
                    true,
                );
            }
        }
        (Some("ah"), 2) if context[1] == "cancel" => {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|since| since.as_secs() as i64)
                .unwrap_or(0);
            let listings = api.auction_listings_by_seller(uuid, now);
            for listing in listings.into_iter().take(20) {
                let text = listing.id.to_string();
                if partial_lower.is_empty() || text.starts_with(&partial_lower) {
                    candidates.push((text, "Ваш лот"));
                }
            }
        }
        (Some("home"), 1) | (Some("delhome"), 1) => {
            if let Ok(db) = api.storage() {
                if let Ok(homes) = db.essentials_homes(uuid) {
                    prefix_candidates(
                        homes.into_iter().map(|home| home.name).collect(),
                        "Дом",
                        true,
                    );
                }
            }
        }
        (Some("warp"), 1) | (Some("delwarp"), 1) => {
            if let Ok(db) = api.storage() {
                if let Ok(warps) = db.essentials_warps() {
                    prefix_candidates(
                        warps.into_iter().map(|warp| warp.name).collect(),
                        "Варп",
                        true,
                    );
                }
            }
        }
        (Some("bal" | "balance"), 1) => {
            prefix_candidates(online_player_names(api, None), "Игрок", true);
        }
        (Some("pay" | "tpa" | "msg" | "w" | "tell"), 1) => {
            prefix_candidates(
                online_player_names(api, self_name.as_deref()),
                "Игрок",
                true,
            );
        }
        (Some("eco"), 2) if matches!(context[1].as_str(), "give" | "take" | "set") => {
            prefix_candidates(online_player_names(api, None), "Игрок", true);
        }
        (Some("perm"), 2) if matches!(context[1].as_str(), "user" | "check") => {
            prefix_candidates(online_player_names(api, None), "Игрок", true);
        }
        (Some("perm"), 2) if context[1] == "group" => {
            if let Ok(db) = api.storage() {
                if let Ok(groups) = db.perm_groups() {
                    prefix_candidates(
                        groups.into_iter().map(|group| group.name).collect(),
                        "Группа",
                        true,
                    );
                }
            }
        }
        (Some("perm"), 4) if context[1] == "user" && context[3] == "setgroup" => {
            if let Ok(db) = api.storage() {
                if let Ok(groups) = db.perm_groups() {
                    prefix_candidates(
                        groups.into_iter().map(|group| group.name).collect(),
                        "Группа",
                        true,
                    );
                }
            }
        }
        (Some("co"), count) if count >= 2
            && matches!(context[1].as_str(), "lookup" | "rollback" | "restore") =>
        {
            let players = online_player_names(api, None);
            if partial_lower.starts_with("u:") {
                prefix_candidates(
                    players.into_iter().map(|name| format!("u:{name}")).collect(),
                    "Игрок",
                    true,
                );
            } else if partial_lower.starts_with("t:") || partial_lower.is_empty() {
                let times: Vec<String> = ["10m", "30m", "1h", "6h", "1d", "2d"]
                    .into_iter()
                    .map(|value| format!("t:{value}"))
                    .collect();
                prefix_candidates(times, "Период", true);
                if partial_lower.is_empty() {
                    prefix_candidates(
                        players
                            .into_iter()
                            .take(8)
                            .map(|name| format!("u:{name}"))
                            .collect(),
                        "Игрок",
                        false,
                    );
                }
            } else if partial_lower.starts_with("r:") || partial_lower.is_empty() {
                prefix_candidates(
                    ["5", "10", "25", "50"]
                        .into_iter()
                        .map(|value| format!("r:{value}"))
                        .collect(),
                    "Радиус",
                    true,
                );
            }
        }
        _ => {}
    }
    for (text, tooltip) in candidates.into_iter().take(40) {
        add_completion(event, range, text, tooltip);
    }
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
