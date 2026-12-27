//! Protect module: light CoreProtect-style block logging, lookup, rollback and restore.
//!
//! Hooks only enqueue records into an in-memory `mpsc` channel. A background thread flushes the
//! queue into SQLite in batched `BEGIN IMMEDIATE ... COMMIT` transactions, once per configured
//! interval or as soon as 100 rows are waiting, so block events never touch SQLite on the game
//! thread. `/co lookup|rollback|restore` flush the queue first so recent changes are visible.

use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, LazyLock, Mutex, MutexGuard,
        mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use mod_api::{
    BlockChangeCause, BlockChangedByEvent, BlockUpdateFlags, Command, CommandArgumentValue,
    CommandInvocation, CommandSource, Flow, ITEMS, ItemStack, LevelHost, PlayerContainerCloseEvent,
    PlayerContainerOpenEvent, RegisterCommandsEvent, RunModCommandEvent, ServerHost, Text,
};

use crate::{
    api::{
        Database, OverloadAPI,
        storage::{CoFilter, CoLogEntry, CoLogRow, uuid_key},
        text::{colored, plain},
    },
    core::{config::OverloadConfig, module::OverloadModule},
};

const PERM_ADMIN: &str = "overload.protect.admin";
const PERM_INSPECT: &str = "overload.protect.inspect";
const PERM_LOOKUP: &str = "overload.protect.lookup";
const PERM_ROLLBACK: &str = "overload.protect.rollback";

const BATCH_ROWS: usize = 100;
const MAX_PENDING_ROWS: usize = 1000;
const LOOKUP_LIMIT: u32 = 20;
const INSPECT_LIMIT: u32 = 10;
const HISTORY_LIMIT: u32 = 5000;
const BLOCK_ACTIONS: [&str; 4] = ["break", "place", "interact", "explode"];
const USAGE: &str = "Использование: /co i | /co inspect, /co lookup [u:<player>] [t:<time>] [r:<radius>], /co rollback [u:<player>] [t:<time>] [r:<radius>], /co restore [u:<player>] [t:<time>] [r:<radius>]";

enum LogMessage {
    Record(CoLogEntry),
    Flush(SyncSender<()>),
    Shutdown,
}

struct ProtectState {
    enabled: bool,
    retention_days: u64,
    batch_interval_ms: u64,
    default_radius: i32,
    max_radius: i32,
    sender: Option<Sender<LogMessage>>,
    worker: Option<JoinHandle<()>>,
    inspectors: HashSet<u128>,
    open_containers: HashMap<u128, OpenContainer>,
}

impl Default for ProtectState {
    fn default() -> Self {
        let defaults = crate::core::config::ProtectConfig::default();
        Self {
            enabled: defaults.enabled,
            retention_days: defaults.retention_days,
            batch_interval_ms: defaults.batch_interval_ms,
            default_radius: defaults.default_radius,
            max_radius: defaults.max_radius,
            sender: None,
            worker: None,
            inspectors: HashSet::new(),
            open_containers: HashMap::new(),
        }
    }
}

#[derive(Clone)]
struct SlotSnapshot {
    stack: Option<ItemStack>,
    data: Option<String>,
}

struct OpenContainer {
    dimension: String,
    pos: [i32; 3],
    slots: Vec<SlotSnapshot>,
}

static STATE: LazyLock<Mutex<ProtectState>> =
    LazyLock::new(|| Mutex::new(ProtectState::default()));

fn state() -> MutexGuard<'static, ProtectState> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn now_ts() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as i64)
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

fn denied(node: &str) -> Vec<Text> {
    vec![red(format!(
        "Недостаточно прав: нужно право {PERM_ADMIN} или {node}."
    ))]
}

fn stop_worker() {
    let (sender, worker) = {
        let mut state = state();
        (state.sender.take(), state.worker.take())
    };
    if let Some(sender) = sender {
        let _ = sender.send(LogMessage::Shutdown);
    }
    if let Some(worker) = worker {
        let _ = worker.join();
    }
}

fn flush_batch(db: &Database, batch: &mut Vec<CoLogEntry>) {
    if batch.is_empty() {
        return;
    }
    match db.co_insert_batch(batch) {
        Ok(()) => batch.clear(),
        Err(error) => {
            eprintln!("[overload_core] protect batch flush failed: {error}");
            if batch.len() > MAX_PENDING_ROWS {
                let excess = batch.len() - MAX_PENDING_ROWS;
                batch.drain(..excess);
            }
        }
    }
}

fn writer_loop(rx: Receiver<LogMessage>, db: Arc<Database>, interval: Duration) {
    let mut batch: Vec<CoLogEntry> = Vec::new();
    let mut last_flush = Instant::now();
    loop {
        let wait = interval.saturating_sub(last_flush.elapsed());
        match rx.recv_timeout(wait) {
            Ok(LogMessage::Record(entry)) => {
                batch.push(entry);
                if batch.len() >= BATCH_ROWS || last_flush.elapsed() >= interval {
                    flush_batch(&db, &mut batch);
                    last_flush = Instant::now();
                }
            }
            Ok(LogMessage::Flush(ack)) => {
                flush_batch(&db, &mut batch);
                last_flush = Instant::now();
                let _ = ack.send(());
            }
            Ok(LogMessage::Shutdown) => {
                flush_batch(&db, &mut batch);
                break;
            }
            Err(RecvTimeoutError::Timeout) => {
                if !batch.is_empty() {
                    flush_batch(&db, &mut batch);
                }
                last_flush = Instant::now();
            }
            Err(RecvTimeoutError::Disconnected) => {
                flush_batch(&db, &mut batch);
                break;
            }
        }
    }
}

fn enqueue(entries: impl IntoIterator<Item = CoLogEntry>) {
    let sender = state().sender.clone();
    let Some(sender) = sender else {
        return;
    };
    for entry in entries {
        let _ = sender.send(LogMessage::Record(entry));
    }
}

/// Blocks the calling command until the writer has committed every record queued before it.
fn flush_now() {
    let sender = state().sender.clone();
    let Some(sender) = sender else {
        return;
    };
    let (ack_tx, ack_rx) = mpsc::sync_channel::<()>(0);
    if sender.send(LogMessage::Flush(ack_tx)).is_ok() {
        let _ = ack_rx.recv_timeout(Duration::from_secs(2));
    }
}

pub struct ProtectModule;

pub static PROTECT: ProtectModule = ProtectModule;

impl OverloadModule for ProtectModule {
    fn name(&self) -> &'static str {
        "protect"
    }

    fn on_enable(&self, api: &OverloadAPI, config: &OverloadConfig) -> Result<(), String> {
        stop_worker();
        {
            let mut state = state();
            state.enabled = config.protect.enabled;
            state.retention_days = config.protect.retention_days;
            state.batch_interval_ms = config.protect.batch_interval_ms;
            state.default_radius = config.protect.default_radius;
            state.max_radius = config.protect.max_radius;
            state.inspectors.clear();
            state.open_containers.clear();
        }
        if !config.protect.enabled {
            return Ok(());
        }
        let db = api.storage().map_err(|error| error.to_string())?;
        if config.protect.retention_days > 0 {
            let keep_secs = i64::try_from(config.protect.retention_days)
                .unwrap_or(i64::MAX / 86400)
                .saturating_mul(86400);
            let before = now_ts().saturating_sub(keep_secs);
            if let Err(error) = db.co_cleanup(before) {
                return Err(format!("protect retention cleanup: {error}"));
            }
        }
        let interval = Duration::from_millis(config.protect.batch_interval_ms.clamp(50, 60_000));
        let (tx, rx) = mpsc::channel::<LogMessage>();
        let db_for_worker = db.clone();
        let worker = thread::Builder::new()
            .name("overload-protect-writer".into())
            .spawn(move || writer_loop(rx, db_for_worker, interval))
            .map_err(|error| format!("spawn protect writer: {error}"))?;
        let mut state = state();
        state.sender = Some(tx);
        state.worker = Some(worker);
        Ok(())
    }

    fn on_disable(&self, _api: &OverloadAPI) {
        stop_worker();
        let mut state = state();
        state.inspectors.clear();
        state.open_containers.clear();
    }
}

// --- block logging -------------------------------------------------------------------------

fn state_is_air(level: &dyn LevelHost, state: mod_api::BlockState) -> bool {
    if let Some(is_air) = level.block_states().is_air(state) {
        return is_air;
    }
    level.state_string(state).is_some_and(|name| {
        name.starts_with("minecraft:air")
            || name.starts_with("minecraft:cave_air")
            || name.starts_with("minecraft:void_air")
    })
}

fn classify_player_change(level: &dyn LevelHost, old: mod_api::BlockState, new: mod_api::BlockState) -> Option<&'static str> {
    let old_air = state_is_air(level, old);
    let new_air = state_is_air(level, new);
    match (old_air, new_air) {
        (true, false) => Some("place"),
        (false, true) => Some("break"),
        (false, false) => Some("interact"),
        (true, true) => None,
    }
}

/// Records player block changes (`break`/`place`/`interact`) and explosion block loss (`explode`).
/// Rollbacks write with cause `Mod` and are therefore never logged again.
pub fn on_block_changed(
    api: &OverloadAPI,
    level: &dyn LevelHost,
    event: &mut BlockChangedByEvent<'_>,
) {
    if !state().enabled {
        return;
    }
    let (actor_uuid, actor_name, action) = match event.cause {
        BlockChangeCause::Player { uuid } => {
            let name = api
                .sessions()
                .get(*uuid)
                .map(|session| session.name)
                .unwrap_or_else(|| uuid_key(*uuid));
            let Some(action) = classify_player_change(level, event.old, event.new) else {
                return;
            };
            (uuid_key(*uuid), name, action)
        }
        BlockChangeCause::Explosion { kind, .. } => {
            if state_is_air(level, event.old) {
                return;
            }
            (
                "#explosion".to_owned(),
                kind.clone().unwrap_or_else(|| "#explosion".to_owned()),
                "explode",
            )
        }
        _ => return,
    };
    let old_data = level.state_string(event.old);
    let new_data = level.state_string(event.new);
    enqueue([CoLogEntry {
        ts: now_ts(),
        actor_uuid,
        actor_name,
        action: action.to_owned(),
        dimension: event.dimension.key().id().to_owned(),
        x: event.pos.x,
        y: event.pos.y,
        z: event.pos.z,
        old_data,
        new_data,
        rolled_back: false,
    }]);
}

// --- container logging ---------------------------------------------------------------------

fn item_data(host: &dyn ServerHost, stack: &ItemStack) -> String {
    format!("{} x{}", stack.item().id(host), stack.count())
}

fn snapshot_container(
    host: &mut dyn ServerHost,
    dimension: &str,
    pos: [i32; 3],
) -> Option<Vec<SlotSnapshot>> {
    let level = host.level(dimension)?;
    let capability = level.capability(host, &ITEMS, pos, None)?;
    let size = capability.size(host).min(256);
    let mut slots = Vec::with_capacity(size);
    for index in 0..size {
        let stack = capability
            .resource(host, index)
            .map(|resource| resource.as_stack().clone());
        let data = stack.as_ref().map(|stack| item_data(host, stack));
        slots.push(SlotSnapshot { stack, data });
    }
    Some(slots)
}

/// Snapshots a block container when a player opens it.
///
/// Horizon 26.4.1 has `menu_slot_take` for takes and an actor-less `contents_changed` notice, but
/// no post-write hook naming the player who inserted an item. Diffing the container's official
/// `container_listing` at open and close captures both `container_add` and `container_take` as the
/// net change of that player's visit without touching the game thread's SQLite path.
pub fn on_container_open(
    host: &mut dyn ServerHost,
    event: &mut PlayerContainerOpenEvent<'_>,
) {
    if !state().enabled {
        return;
    }
    let Some(pos) = event.pos else {
        return;
    };
    let dimension = event.dimension.to_owned();
    let Some(slots) = snapshot_container(host, &dimension, pos) else {
        return;
    };
    state().open_containers.insert(
        event.player,
        OpenContainer {
            dimension,
            pos,
            slots,
        },
    );
}

fn container_changes(
    old: &[SlotSnapshot],
    new: &[SlotSnapshot],
) -> Vec<(&'static str, Option<String>, Option<String>)> {
    let mut changes = Vec::new();
    let slots = old.len().max(new.len());
    for index in 0..slots {
        let old_slot = old.get(index);
        let new_slot = new.get(index);
        let old_stack = old_slot.and_then(|slot| slot.stack.as_ref());
        let new_stack = new_slot.and_then(|slot| slot.stack.as_ref());
        if old_stack == new_stack {
            continue;
        }
        let old_data = old_slot.and_then(|slot| slot.data.clone());
        let new_data = new_slot.and_then(|slot| slot.data.clone());
        match (old_stack, new_stack) {
            (Some(old_stack), Some(new_stack)) if old_stack.is_stackable_with(new_stack) => {
                if new_stack.count() > old_stack.count() {
                    changes.push(("container_add", old_data, new_data));
                } else {
                    changes.push(("container_take", old_data, new_data));
                }
            }
            (Some(_), Some(_)) => {
                changes.push(("container_take", old_data.clone(), None));
                changes.push(("container_add", old_data, new_data));
            }
            (Some(_), None) => changes.push(("container_take", old_data, None)),
            (None, Some(_)) => changes.push(("container_add", old_data, new_data)),
            (None, None) => {}
        }
    }
    changes
}

pub fn on_container_close(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    event: &mut PlayerContainerCloseEvent<'_>,
) {
    let stored = state().open_containers.remove(&event.player);
    if !state().enabled {
        return;
    }
    let Some(stored) = stored else {
        return;
    };
    if event.pos.is_some_and(|pos| pos != stored.pos) {
        return;
    }
    let Some(new_slots) = snapshot_container(host, &stored.dimension, stored.pos) else {
        return;
    };
    let changes = container_changes(&stored.slots, &new_slots);
    if changes.is_empty() {
        return;
    }
    let actor_name = if event.name.trim().is_empty() {
        api.sessions()
            .get(event.player)
            .map(|session| session.name)
            .unwrap_or_else(|| uuid_key(event.player))
    } else {
        event.name.to_owned()
    };
    let ts = now_ts();
    let actor_uuid = uuid_key(event.player);
    enqueue(changes.into_iter().map(|(action, old_data, new_data)| CoLogEntry {
        ts,
        actor_uuid: actor_uuid.clone(),
        actor_name: actor_name.clone(),
        action: action.to_owned(),
        dimension: stored.dimension.clone(),
        x: stored.pos[0],
        y: stored.pos[1],
        z: stored.pos[2],
        old_data,
        new_data,
        rolled_back: false,
    }));
}

// --- inspector -----------------------------------------------------------------------------

fn can_use(api: &OverloadAPI, source: &CommandSource, node: &str) -> bool {
    match source {
        CommandSource::Console { .. } => true,
        CommandSource::Player { player, .. } => {
            let uuid = player.uuid();
            api.has_permission(uuid, PERM_ADMIN) || api.has_permission(uuid, node)
        }
        _ => false,
    }
}

fn has_node(api: &OverloadAPI, player: u128, node: &str) -> bool {
    api.has_permission(player, PERM_ADMIN) || api.has_permission(player, node)
}

/// Inspector click handler for left/right clicks on a block.
pub fn on_block_click(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    player: u128,
    dimension: &str,
    pos: [i32; 3],
) {
    let active = {
        let mut state = state();
        if !state.inspectors.contains(&player) {
            return;
        }
        if !state.enabled || !has_node(api, player, PERM_INSPECT) {
            state.inspectors.remove(&player);
            return;
        }
        true
    };
    if !active {
        return;
    }
    flush_now();
    let rows = match api.storage() {
        Ok(db) => match db.co_at(dimension, pos[0], pos[1], pos[2], INSPECT_LIMIT) {
            Ok(rows) => rows,
            Err(error) => {
                if let Some(target) = host.player(player) {
                    let _ = target.tell(
                        host,
                        red(format!("Ошибка чтения журнала: {error}")),
                    );
                }
                return;
            }
        },
        Err(error) => {
            if let Some(target) = host.player(player) {
                let _ = target.tell(host, red(format!("Хранилище недоступно: {error}")));
            }
            return;
        }
    };
    let mut lines = Vec::new();
    if rows.is_empty() {
        lines.push(yellow(format!(
            "Инспектор: {dimension} ({}, {}, {}) — записей нет.",
            pos[0], pos[1], pos[2]
        )));
    } else {
        lines.push(yellow(format!(
            "Инспектор: {dimension} ({}, {}, {}) — последних записей: {}.",
            pos[0],
            pos[1],
            pos[2],
            rows.len()
        )));
        for row in &rows {
            lines.push(plain(format_inspect_row(row)));
        }
    }
    if let Some(target) = host.player(player) {
        for line in lines {
            let _ = target.tell(host, line);
        }
    }
}

// --- formatting ----------------------------------------------------------------------------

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
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}",
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    )
}

fn format_time_only(ts: i64) -> String {
    let full = format_ts(ts);
    full.get(11..).unwrap_or(&full).to_owned()
}

fn change_text(row: &CoLogRow) -> String {
    match (&row.old_data, &row.new_data) {
        (Some(old), Some(new)) if old == new => old.clone(),
        (Some(old), Some(new)) => format!("{old} -> {new}"),
        (Some(old), None) => format!("{old} -> пусто"),
        (None, Some(new)) => format!("пусто -> {new}"),
        (None, None) => String::new(),
    }
}

fn format_inspect_row(row: &CoLogRow) -> String {
    let rolled = if row.rolled_back { " [ОТКАЧЕНО]" } else { "" };
    let change = change_text(row);
    if change.is_empty() {
        format!(
            "[{}] {}: {}{}",
            format_time_only(row.ts),
            row.actor_name,
            row.action,
            rolled
        )
    } else {
        format!(
            "[{}] {}: {} | {}{}",
            format_time_only(row.ts),
            row.actor_name,
            row.action,
            change,
            rolled
        )
    }
}

fn format_lookup_row(row: &CoLogRow) -> String {
    let rolled = if row.rolled_back { " [ОТКАЧЕНО]" } else { "" };
    let change = change_text(row);
    let location = format!(
        "{} ({}, {}, {})",
        row.dimension, row.x, row.y, row.z
    );
    if change.is_empty() {
        format!(
            "[{}] {}: {} @ {}{}",
            format_ts(row.ts),
            row.actor_name,
            row.action,
            location,
            rolled
        )
    } else {
        format!(
            "[{}] {}: {} @ {} | {}{}",
            format_ts(row.ts),
            row.actor_name,
            row.action,
            location,
            change,
            rolled
        )
    }
}

// --- commands ------------------------------------------------------------------------------

pub fn register_commands(event: &mut RegisterCommandsEvent<'_>) {
    event.commands.push(Command::new("co"));
    event.commands.push(Command::new("co i"));
    event.commands.push(Command::new("co inspect"));
    event.commands.push(Command::new("co lookup [args:text]"));
    event.commands.push(Command::new("co rollback [args:text]"));
    event.commands.push(Command::new("co restore [args:text]"));
}

/// Parses `u:<player>`, `t:<time>`, `r:<radius>` tokens from the greedy `[args:text]` query.
/// Horizon's typed `word` argument rejects `:` in tokens, so the colon query form stays one
/// greedy argument; `tab_complete` supplies `u:`/`t:`/`r:` suggestions for mobile clients.
fn query_tokens(invocation: &CommandInvocation) -> Result<Vec<(String, String)>, String> {
    let mut tokens = Vec::new();
    for argument in &invocation.arguments {
        let CommandArgumentValue::String(raw) = &argument.value else {
            continue;
        };
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        let argument_key = argument.name.to_ascii_lowercase();
        if argument_key == "args" {
            for token in raw.split_whitespace() {
                let Some((prefix, value)) = token.split_once(':') else {
                    return Err(format!(
                        "Неизвестный параметр `{token}`. Используйте u:<player>, t:<time>, r:<radius>."
                    ));
                };
                let value = value.trim();
                if value.is_empty() {
                    return Err(format!("Пустое значение параметра `{prefix}:`."));
                }
                let key = prefix.to_ascii_lowercase();
                if !matches!(key.as_str(), "u" | "t" | "r") {
                    return Err(format!(
                        "Неизвестный параметр `{prefix}:`. Используйте u:<player>, t:<time>, r:<radius>."
                    ));
                }
                tokens.push((key, value.to_owned()));
            }
        } else if matches!(argument_key.as_str(), "u" | "t" | "r") {
            tokens.push((argument_key, raw.to_owned()));
        }
    }
    Ok(tokens)
}

pub fn run_mod_command(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    event: &mut RunModCommandEvent<'_>,
) -> Flow {
    let Some(root) = event.command.literals.first() else {
        return Flow::Continue;
    };
    if !root.eq_ignore_ascii_case("co") {
        return Flow::Continue;
    }
    let subcommand = event
        .command
        .literals
        .get(1)
        .map(|literal| literal.to_ascii_lowercase());
    let lines = match subcommand.as_deref() {
        Some("i") | Some("inspect") => cmd_inspect(api, event.source),
        Some("lookup") => cmd_lookup(host, api, event.source, event.command),
        Some("rollback") => cmd_history(host, api, event.source, event.command, false),
        Some("restore") => cmd_history(host, api, event.source, event.command, true),
        _ => vec![plain(USAGE)],
    };
    for line in lines {
        let _ = host.commands().feedback(line);
    }
    Flow::Cancel
}

fn cmd_inspect(api: &OverloadAPI, source: &CommandSource) -> Vec<Text> {
    let Some(uuid) = player_uuid(source) else {
        return vec![red("Команда доступна только игроку.")];
    };
    if !can_use(api, source, PERM_INSPECT) {
        return denied(PERM_INSPECT);
    }
    let active = {
        let mut state = state();
        if state.inspectors.contains(&uuid) {
            state.inspectors.remove(&uuid);
            false
        } else {
            state.inspectors.insert(uuid);
            true
        }
    };
    if active {
        vec![green(
            "Режим инспектора включён. Кликните по блоку или сундуку для просмотра журнала.",
        )]
    } else {
        vec![yellow("Режим инспектора выключен.")]
    }
}

fn player_uuid(source: &CommandSource) -> Option<u128> {
    match source {
        CommandSource::Player { player, .. } => Some(player.uuid()),
        _ => None,
    }
}

pub(crate) fn parse_duration_secs(raw: &str) -> Result<u64, String> {
    let text = raw.trim();
    if text.is_empty() {
        return Err("Укажите время, например t:10m, t:1h или t:2d.".into());
    }
    let mut chars = text.chars();
    let last = chars.next_back().unwrap_or_default();
    let (number, multiplier) = match last.to_ascii_lowercase() {
        's' => (&text[..text.len() - last.len_utf8()], 1u64),
        'm' => (&text[..text.len() - last.len_utf8()], 60),
        'h' => (&text[..text.len() - last.len_utf8()], 3600),
        'd' => (&text[..text.len() - last.len_utf8()], 86_400),
        'w' => (&text[..text.len() - last.len_utf8()], 604_800),
        _ => (text, 1),
    };
    let number: u64 = number
        .trim()
        .parse()
        .map_err(|_| format!("Некорректное время `{raw}`. Примеры: 30s, 10m, 1h, 2d."))?;
    if number == 0 {
        return Err("Время должно быть больше нуля.".into());
    }
    number
        .checked_mul(multiplier)
        .ok_or_else(|| "Слишком большой интервал времени.".into())
}

fn describe_duration(secs: u64) -> String {
    if secs % 86_400 == 0 {
        format!("{}d", secs / 86_400)
    } else if secs % 3600 == 0 {
        format!("{}h", secs / 3600)
    } else if secs % 60 == 0 {
        format!("{}m", secs / 60)
    } else {
        format!("{secs}s")
    }
}

struct CoRequest {
    filter: CoFilter,
    time_secs: u64,
    radius: Option<i32>,
}

fn parse_request(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    source: &CommandSource,
    invocation: &CommandInvocation,
    actions: &[&str],
    rolled_back: Option<bool>,
) -> Result<CoRequest, String> {
    let (default_radius, max_radius) = {
        let state = state();
        (state.default_radius, state.max_radius)
    };
    let max_radius = max_radius.max(1);
    let default_radius = default_radius.clamp(1, max_radius);

    let (dimension, center) = match source {
        CommandSource::Player { player, .. } => {
            let uuid = player.uuid();
            let Some(handle) = host.player(uuid) else {
                return Err("Игрок не в сети.".into());
            };
            let Some(dimension) = handle.dimension(host).map(|dim| dim.to_string()) else {
                return Err("Не удалось определить измерение игрока.".into());
            };
            let Some(position) = handle.entity().position(host) else {
                return Err("Не удалось определить позицию игрока.".into());
            };
            (
                Some(dimension),
                Some((
                    position[0].floor() as i32,
                    position[1].floor() as i32,
                    position[2].floor() as i32,
                )),
            )
        }
        _ => (None, None),
    };

    let mut actor = None;
    let mut time_secs = 3600u64;
    let mut radius = if center.is_some() {
        Some(default_radius)
    } else {
        None
    };

    for (key, value) in query_tokens(invocation)? {
        match key.as_str() {
            "u" => {
                actor = Some(match api.resolve_player(host, &value) {
                    Some((_, name)) => name,
                    None => value,
                });
            }
            "t" => time_secs = parse_duration_secs(&value)?,
            "r" => {
                if center.is_none() {
                    return Err("Радиус можно указать только игроку.".into());
                }
                let parsed: i32 = value
                    .parse()
                    .map_err(|_| format!("Некорректный радиус `{value}`."))?;
                radius = Some(parsed.clamp(0, max_radius));
            }
            other => {
                return Err(format!(
                    "Неизвестный параметр `{other}`. Используйте u:<player>, t:<time>, r:<radius>."
                ));
            }
        }
    }

    let since_ts = now_ts().saturating_sub(i64::try_from(time_secs).unwrap_or(i64::MAX / 2));
    let filter = CoFilter {
        actor,
        since_ts: Some(since_ts),
        dimension: dimension.clone(),
        center: if radius.is_some() { center } else { None },
        radius: if radius.is_some() { radius } else { None },
        actions: actions.iter().map(|action| (*action).to_owned()).collect(),
        rolled_back,
    };
    Ok(CoRequest {
        filter,
        time_secs,
        radius,
    })
}

fn filter_summary(request: &CoRequest) -> String {
    let mut parts = Vec::new();
    if let Some(actor) = &request.filter.actor {
        parts.push(format!("u:{actor}"));
    }
    parts.push(format!("t:{}", describe_duration(request.time_secs)));
    if let Some(radius) = request.radius {
        parts.push(format!("r:{radius}"));
    }
    parts.join(" ")
}

fn cmd_lookup(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    source: &CommandSource,
    invocation: &CommandInvocation,
) -> Vec<Text> {
    if !can_use(api, source, PERM_LOOKUP) {
        return denied(PERM_LOOKUP);
    }
    let request = match parse_request(host, api, source, invocation, &[], None) {
        Ok(request) => request,
        Err(error) => return vec![red(error)],
    };
    flush_now();
    let db = match api.storage() {
        Ok(db) => db,
        Err(error) => return vec![red(format!("Хранилище недоступно: {error}"))],
    };
    let rows = match db.co_query(&request.filter, true, LOOKUP_LIMIT) {
        Ok(rows) => rows,
        Err(error) => return vec![red(format!("Ошибка чтения журнала: {error}"))],
    };
    let summary = filter_summary(&request);
    if rows.is_empty() {
        return vec![yellow(format!("Совпадений не найдено ({summary})."))];
    }
    let mut lines = vec![yellow(format!(
        "Результаты /co lookup ({summary}): показаны последние {} из не более чем {LOOKUP_LIMIT} записей.",
        rows.len()
    ))];
    for row in &rows {
        lines.push(plain(format_lookup_row(row)));
    }
    lines
}

fn apply_block_state(
    host: &mut dyn ServerHost,
    dimension: &str,
    pos: [i32; 3],
    state_name: &str,
) -> Result<bool, String> {
    let Some(target) = host.block_state_id(state_name) else {
        return Err(format!("неизвестное состояние блока `{state_name}`"));
    };
    let Some(level) = host.level(dimension) else {
        return Err(format!("измерение `{dimension}` не загружено"));
    };
    if level.block_state(host, pos) == Some(target) {
        return Ok(true);
    }
    match level.set_block(
        host,
        pos,
        target,
        BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS,
    ) {
        Ok(true) => Ok(true),
        Ok(false) => Err("мир отказал в установке блока".into()),
        Err(error) => Err(format!("ошибка установки блока: {error:?}")),
    }
}

fn cmd_history(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    source: &CommandSource,
    invocation: &CommandInvocation,
    restore: bool,
) -> Vec<Text> {
    if !can_use(api, source, PERM_ROLLBACK) {
        return denied(PERM_ROLLBACK);
    }
    let request = match parse_request(
        host,
        api,
        source,
        invocation,
        &BLOCK_ACTIONS,
        Some(restore),
    ) {
        Ok(request) => request,
        Err(error) => return vec![red(error)],
    };
    flush_now();
    let db = match api.storage() {
        Ok(db) => db,
        Err(error) => return vec![red(format!("Хранилище недоступно: {error}"))],
    };
    let rows = match db.co_query(&request.filter, !restore, HISTORY_LIMIT) {
        Ok(rows) => rows,
        Err(error) => return vec![red(format!("Ошибка чтения журнала: {error}"))],
    };
    let summary = filter_summary(&request);
    if rows.is_empty() {
        return vec![yellow(format!("Совпадений не найдено ({summary})."))];
    }
    let mut applied_ids = Vec::new();
    let mut applied = 0usize;
    let mut skipped = 0usize;
    let mut first_error: Option<String> = None;
    for row in &rows {
        let data = if restore {
            row.new_data.as_deref()
        } else {
            row.old_data.as_deref()
        };
        let Some(data) = data else {
            skipped += 1;
            continue;
        };
        match apply_block_state(host, &row.dimension, [row.x, row.y, row.z], data) {
            Ok(true) => {
                applied += 1;
                applied_ids.push(row.id);
            }
            Ok(false) => skipped += 1,
            Err(error) => {
                skipped += 1;
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
    }
    let marked = match db.co_set_rolled_back(&applied_ids, !restore) {
        Ok(marked) => marked,
        Err(error) => {
            return vec![
                green(format!(
                    "{}: изменено блоков {applied}, пропущено {skipped}.",
                    if restore { "Восстановление" } else { "Откат" }
                )),
                red(format!("Не удалось обновить отметки rolled_back: {error}")),
            ];
        }
    };
    let mut lines = vec![green(format!(
        "{} ({summary}): изменено блоков {applied}, пропущено {skipped}, отмечено записей {marked}.",
        if restore {
            "Восстановление завершено"
        } else {
            "Откат завершён"
        }
    ))];
    if rows.len() >= HISTORY_LIMIT as usize {
        lines.push(yellow(format!(
            "Достигнут лимит {HISTORY_LIMIT} записей за операцию; при необходимости повторите команду."
        )));
    }
    if let Some(error) = first_error {
        lines.push(yellow(format!("Первая пропущенная запись: {error}.")));
    }
    lines
}

/// Outcome of a programmatic rollback/restore through the Control Plane API.
#[derive(Clone, Debug)]
pub struct HistoryResult {
    pub matched: usize,
    pub applied: usize,
    pub skipped: usize,
    pub marked: usize,
}

/// Programmatic `/co rollback` / `/co restore` used by `ai_api` tools. Runs on the server thread
/// (needs `ServerHost` for block writes), flushes queued protect records first and marks only
/// records whose world write succeeded (or already matched the target state).
pub fn history_from_api(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    actor: Option<&str>,
    since_secs: u64,
    center: Option<(i32, i32, i32)>,
    radius: Option<i32>,
    dimension: Option<String>,
    restore: bool,
) -> Result<HistoryResult, String> {
    let (default_radius, max_radius) = {
        let state = state();
        (state.default_radius, state.max_radius)
    };
    let max_radius = max_radius.max(1);
    let default_radius = default_radius.clamp(1, max_radius);
    let radius = if center.is_some() {
        Some(radius.unwrap_or(default_radius).clamp(0, max_radius))
    } else {
        None
    };
    let since_ts = now_ts().saturating_sub(i64::try_from(since_secs).unwrap_or(i64::MAX / 2));
    let filter = CoFilter {
        actor: actor
            .map(str::trim)
            .filter(|actor| !actor.is_empty())
            .map(str::to_owned),
        since_ts: Some(since_ts),
        dimension: dimension
            .map(|dim| dim.trim().to_owned())
            .filter(|dim| !dim.is_empty()),
        center: if radius.is_some() { center } else { None },
        radius,
        actions: BLOCK_ACTIONS.iter().map(|action| (*action).to_owned()).collect(),
        rolled_back: Some(restore),
    };
    flush_now();
    let db = api.storage().map_err(|error| error.to_string())?;
    let rows = db
        .co_query(&filter, !restore, HISTORY_LIMIT)
        .map_err(|error| format!("co_logs query failed: {error}"))?;
    if rows.is_empty() {
        return Ok(HistoryResult {
            matched: 0,
            applied: 0,
            skipped: 0,
            marked: 0,
        });
    }
    let mut applied_ids = Vec::new();
    let mut applied = 0usize;
    let mut skipped = 0usize;
    for row in &rows {
        let data = if restore {
            row.new_data.as_deref()
        } else {
            row.old_data.as_deref()
        };
        let Some(data) = data else {
            skipped += 1;
            continue;
        };
        match apply_block_state(host, &row.dimension, [row.x, row.y, row.z], data) {
            Ok(true) => {
                applied += 1;
                applied_ids.push(row.id);
            }
            Ok(false) => skipped += 1,
            Err(_) => skipped += 1,
        }
    }
    let marked = db
        .co_set_rolled_back(&applied_ids, !restore)
        .map_err(|error| format!("co_logs flag update failed: {error}"))?;
    Ok(HistoryResult {
        matched: rows.len(),
        applied,
        skipped,
        marked,
    })
}
