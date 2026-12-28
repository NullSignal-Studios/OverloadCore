//! Menus module: native virtual chest GUIs (`host.open_menu`) with click routing and the
//! `/menu` hub.
//!
//! Horizon's `open_menu` chest menus never move items on a click: every click (including
//! shift-click, `mode == 1`) reaches `menu_clicked` and the server decides what happens.
//! Decorative icons therefore cannot be taken, dragged or swapped out; clicks in the player
//! inventory part below the menu are ignored.

use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex, MutexGuard},
};

use mod_api::{
    Command, CommandSource, Flow, ItemStack, MenuClickedEvent, MenuClosedEvent, MenuReplace,
    PermissionLevel, PlayerRef, RegisterCommandsEvent, RunModCommandEvent, ServerHost, Text,
};

use crate::{
    api::{
        OverloadAPI,
        text::{colored, rich},
    },
    core::{
        config::{MenusConfig, OverloadConfig},
        module::OverloadModule,
    },
    modules::{auction, shop},
};

pub const PERM_USE: &str = "overload.menus.use";

/// Which module owns the click handling of an open OverloadCore menu window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuOwner {
    Hub,
    Shop,
    Auction,
}

struct MenusState {
    config: MenusConfig,
    open: HashMap<(u128, i32), MenuOwner>,
}

impl Default for MenusState {
    fn default() -> Self {
        Self {
            config: MenusConfig::default(),
            open: HashMap::new(),
        }
    }
}

static STATE: LazyLock<Mutex<MenusState>> = LazyLock::new(|| Mutex::new(MenusState::default()));

fn state() -> MutexGuard<'static, MenusState> {
    STATE.lock().unwrap_or_else(|error| error.into_inner())
}

pub fn is_enabled() -> bool {
    state().config.enabled
}

fn red(message: impl Into<String>) -> Text {
    colored(message, "red")
}

fn yellow(message: impl Into<String>) -> Text {
    colored(message, "yellow")
}

// --- text and icon helpers -----------------------------------------------------------------

/// Rich item name/lore text (legacy `&`, `&#RRGGBB`, gradients) with italics turned off so
/// custom item names look like normal UI labels.
pub(crate) fn item_text(input: &str) -> Text {
    let mut text = rich(input);
    text.style.italic = Some(false);
    text
}

/// Gradient title in the amber `[display]` palette.
pub(crate) fn title(text: &str) -> Text {
    rich(&format!("<g:#FFB300:#FF6D00>&l{text}</g>"))
}

pub(crate) fn pretty_item_name(id: &str) -> String {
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

/// Display name of a stack: custom name, else the localized block/item name, else prettified id.
pub(crate) fn item_name(host: &dyn ServerHost, stack: &ItemStack) -> String {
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

pub(crate) fn item_name_by_id(host: &dyn ServerHost, item_id: &str) -> String {
    item_stack(host, item_id, 1)
        .map(|stack| item_name(host, &stack))
        .unwrap_or_else(|| pretty_item_name(item_id))
}

/// Builds a plain stack from an item id through the vanilla item JSON codec.
pub(crate) fn item_stack(host: &dyn ServerHost, item_id: &str, count: u32) -> Option<ItemStack> {
    let id_json = serde_json::to_string(item_id).ok()?;
    let json = format!(r#"{{"id":{id_json},"count":{}}}"#, count.clamp(1, 99));
    let mut stack = host.item_from_json(&json).ok().flatten()?;
    if count > 99 {
        let _ = stack.set_count(count.min(9999));
    }
    Some(stack)
}

/// Builds an icon stack with a custom name and lore lines.
pub(crate) fn icon(
    host: &dyn ServerHost,
    item_id: &str,
    name: &str,
    lore: &[&str],
) -> Option<ItemStack> {
    let mut stack = item_stack(host, item_id, 1)?;
    let name_text = item_text(name);
    let lore_texts: Vec<Text> = lore
        .iter()
        .map(|line| item_text(if line.is_empty() { " " } else { line }))
        .collect();
    stack
        .set_display(host, Some(&name_text), &lore_texts)
        .ok()?;
    Some(stack)
}

/// Graphite glass pane used to fill unused slots.
pub(crate) fn filler(host: &dyn ServerHost) -> Option<ItemStack> {
    icon(host, "minecraft:gray_stained_glass_pane", " ", &[])
}

// --- menu window plumbing ------------------------------------------------------------------

/// Opens a native chest menu for `uuid`, registering click routing for the new window.
pub(crate) fn open_menu(
    host: &mut dyn ServerHost,
    uuid: u128,
    owner: MenuOwner,
    rows: u8,
    title: Text,
    items: Vec<Option<ItemStack>>,
) -> Option<i32> {
    match host.open_menu(uuid, rows.clamp(1, 6), title, items, MenuReplace::CloseFirst) {
        Ok(Some(window)) => {
            state().open.insert((uuid, window), owner);
            Some(window)
        }
        Ok(None) => None,
        Err(_) => None,
    }
}

/// Replaces the contents of an open OverloadCore menu without reopening it (page turn, rebuild).
pub(crate) fn refresh_items(
    host: &mut dyn ServerHost,
    uuid: u128,
    window: i32,
    items: Vec<Option<ItemStack>>,
) -> bool {
    host.menu_set_items(uuid, window, items).is_ok()
}

pub(crate) fn tell(host: &mut dyn ServerHost, uuid: u128, message: Text) {
    if let Some(player) = host.player(uuid) {
        let _ = player.tell(host, message);
    }
}

// --- inventory helpers (36 main slots) -----------------------------------------------------

/// Reads the 36 main inventory slots (0..9 hotbar, 9..36 storage) of an online player.
pub(crate) fn main_inventory(host: &dyn ServerHost, player: PlayerRef) -> Vec<Option<ItemStack>> {
    let mut slots: Vec<Option<ItemStack>> = vec![None; 36];
    if let Some(entries) = player.inventory_slots(host) {
        for (slot, stack) in entries {
            if let Some(entry) = slots.get_mut(slot as usize) {
                *entry = Some(stack);
            }
        }
    }
    slots
}

pub(crate) fn stack_limit(host: &dyn ServerHost, stack: &ItemStack) -> u32 {
    host.max_stack_size(stack.item()).unwrap_or(64).clamp(1, 99)
}

/// Plans slot writes that add `stack` (matching stacks first, then empty slots, hotbar first).
/// Returns `None` when the whole stack does not fit.
pub(crate) fn add_updates(
    slots: &[Option<ItemStack>],
    stack: &ItemStack,
    max_stack: u32,
) -> Option<Vec<(u32, Option<ItemStack>)>> {
    let max_stack = max_stack.clamp(1, 99);
    let mut left = stack.count();
    let mut updates = Vec::new();
    for (index, slot) in slots.iter().enumerate() {
        if left == 0 {
            break;
        }
        let Some(existing) = slot else {
            continue;
        };
        if !existing.is_stackable_with(stack) || existing.count() >= max_stack {
            continue;
        }
        let add = (max_stack - existing.count()).min(left);
        let mut updated = existing.clone();
        updated.set_count(existing.count() + add).ok()?;
        updates.push((index as u32, Some(updated)));
        left -= add;
    }
    for (index, slot) in slots.iter().enumerate() {
        if left == 0 {
            break;
        }
        if slot.is_some() {
            continue;
        }
        let add = max_stack.min(left);
        let mut updated = stack.clone();
        updated.set_count(add).ok()?;
        updates.push((index as u32, Some(updated)));
        left -= add;
    }
    (left == 0).then_some(updates)
}

pub(crate) fn can_fit(
    host: &dyn ServerHost,
    slots: &[Option<ItemStack>],
    stack: &ItemStack,
) -> bool {
    add_updates(slots, stack, stack_limit(host, stack)).is_some()
}

/// Plans slot writes that remove `count` plain items matching `template` (same item and
/// components). Returns `None` when fewer than `count` items are present.
pub(crate) fn remove_updates(
    slots: &[Option<ItemStack>],
    template: &ItemStack,
    count: u32,
) -> Option<Vec<(u32, Option<ItemStack>)>> {
    let mut left = count;
    let mut updates = Vec::new();
    for (index, slot) in slots.iter().enumerate() {
        if left == 0 {
            break;
        }
        let Some(existing) = slot else {
            continue;
        };
        if !existing.is_stackable_with(template) {
            continue;
        }
        let take = existing.count().min(left);
        left -= take;
        if take >= existing.count() {
            updates.push((index as u32, None));
        } else {
            updates.push((index as u32, existing.clone().shrink(take)));
        }
    }
    (left == 0).then_some(updates)
}

/// Maximum number of `stack` items that fit into the 36 main slots (matching stacks first,
/// then empty slots).
pub(crate) fn fit_capacity(
    host: &dyn ServerHost,
    slots: &[Option<ItemStack>],
    stack: &ItemStack,
) -> u32 {
    let max_stack = stack_limit(host, stack);
    let mut capacity = 0u32;
    for slot in slots {
        match slot {
            Some(existing) if existing.is_stackable_with(stack) => {
                capacity = capacity.saturating_add(max_stack.saturating_sub(existing.count()));
            }
            None => capacity = capacity.saturating_add(max_stack),
            _ => {}
        }
    }
    capacity
}

/// Total count of plain items matching `template` (same item and components) in main slots.
pub(crate) fn count_matching(slots: &[Option<ItemStack>], template: &ItemStack) -> u32 {
    slots
        .iter()
        .flatten()
        .filter(|existing| existing.is_stackable_with(template))
        .fold(0u32, |total, existing| total.saturating_add(existing.count()))
}

/// Applies planned slot writes; meant to run inside `host.transaction` so an abort restores
/// every slot.
pub(crate) fn apply_updates(
    host: &mut dyn ServerHost,
    player: PlayerRef,
    updates: &[(u32, Option<ItemStack>)],
) -> Result<(), ()> {
    for (slot, stack) in updates {
        player
            .set_inventory_slot(host, *slot, stack.clone())
            .map_err(|_| ())?;
    }
    Ok(())
}

// --- module --------------------------------------------------------------------------------

pub struct MenusModule;

pub static MENUS: MenusModule = MenusModule;

impl OverloadModule for MenusModule {
    fn name(&self) -> &'static str {
        "menus"
    }

    fn on_enable(&self, _api: &OverloadAPI, config: &OverloadConfig) -> Result<(), String> {
        let mut state = state();
        state.config = config.menus.clone();
        if !state.config.enabled {
            state.open.clear();
        }
        Ok(())
    }

    fn on_disable(&self, _api: &OverloadAPI) {
        state().open.clear();
    }
}

pub fn register_commands(event: &mut RegisterCommandsEvent<'_>) {
    event.commands.push(Command::new("menu").alias("hub"));
}

fn player_uuid(source: &CommandSource) -> Option<u128> {
    match source {
        CommandSource::Player { player, .. } => Some(player.uuid()),
        _ => None,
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
    if !root.eq_ignore_ascii_case("menu") && !root.eq_ignore_ascii_case("hub") {
        return Flow::Continue;
    }
    let lines = match player_uuid(event.source) {
        Some(uuid) => cmd_menu(host, api, uuid),
        None => vec![red("Команда доступна только игроку.")],
    };
    for line in lines {
        let _ = host.commands().feedback(line);
    }
    Flow::Cancel
}

fn cmd_menu(host: &mut dyn ServerHost, api: &OverloadAPI, uuid: u128) -> Vec<Text> {
    if !state().config.enabled {
        return vec![yellow("Меню отключены в конфигурации.")];
    }
    if !api.has_permission(uuid, PERM_USE) {
        return vec![red(format!(
            "Недостаточно прав: нужно право {PERM_USE}."
        ))];
    }
    if open_hub(host, api, uuid) {
        Vec::new()
    } else {
        vec![red("Не удалось открыть меню.")]
    }
}

/// Opens the hub menu (`/menu`, `/hub`).
pub fn open_hub(host: &mut dyn ServerHost, api: &OverloadAPI, uuid: u128) -> bool {
    let _ = host.player(uuid);
    let mut items: Vec<Option<ItemStack>> = vec![None; 45];
    items[11] = icon(
        host,
        "minecraft:chest",
        "&#FFB300Магазин",
        &["&7Каталог товаров сервера", " ", "&8Нажмите, чтобы открыть"],
    );
    items[13] = icon(
        host,
        "minecraft:gold_ingot",
        "&#FFB300Аукцион",
        &["&7Лоты игроков", " ", "&8Нажмите, чтобы открыть"],
    );
    items[15] = icon(
        host,
        "minecraft:red_bed",
        "&#E5E7EBДома",
        &["&7Ваши точки возврата", " ", "&8Нажмите, чтобы выполнить /homes"],
    );
    items[20] = icon(
        host,
        "minecraft:compass",
        "&#E5E7EBВарпы",
        &["&7Публичные телепорты", " ", "&8Нажмите, чтобы выполнить /warps"],
    );
    items[22] = icon(
        host,
        "minecraft:grass_block",
        "&#E5E7EBСпавн",
        &["&7Точка спавна сервера", " ", "&8Нажмите, чтобы выполнить /spawn"],
    );
    let balance = api.format_balance(api.get_balance(uuid));
    let balance_lore = format!("&7Ваш баланс: &#FBBF24{balance}");
    items[24] = icon(
        host,
        "minecraft:emerald",
        "&#E5E7EBБаланс",
        &[
            balance_lore.as_str(),
            " ",
            "&8Нажмите, чтобы показать баланс",
        ],
    );
    open_menu(host, uuid, MenuOwner::Hub, 5, title("OVERLOAD"), items).is_some()
}

// --- click routing -------------------------------------------------------------------------

pub fn on_menu_clicked(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    event: &mut MenuClickedEvent,
) {
    let uuid = event.uuid;
    let key = (uuid, event.window);
    let Some(owner) = state().open.get(&key).copied() else {
        return;
    };
    if host.menu(uuid, event.window).is_none() {
        state().open.remove(&key);
        crate::modules::shop::on_menu_closed(uuid, event.window);
        crate::modules::auction::on_menu_closed(uuid, event.window);
        return;
    }
    if !api.is_authenticated(uuid) {
        host.close_menu(uuid);
        return;
    }
    match owner {
        MenuOwner::Hub => handle_hub_click(
            host,
            api,
            uuid,
            event.slot,
            event.button,
            event.mode,
        ),
        MenuOwner::Shop => crate::modules::shop::on_menu_click(
            host,
            api,
            uuid,
            event.window,
            event.slot,
            event.button,
            event.mode,
        ),
        MenuOwner::Auction => crate::modules::auction::on_menu_click(
            host,
            api,
            uuid,
            event.window,
            event.slot,
            event.button,
            event.mode,
        ),
    }
}

pub fn on_menu_closed(event: &MenuClosedEvent) {
    state().open.remove(&(event.uuid, event.window));
    crate::modules::shop::on_menu_closed(event.uuid, event.window);
    crate::modules::auction::on_menu_closed(event.uuid, event.window);
}

fn handle_hub_click(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    uuid: u128,
    slot: i32,
    _button: i32,
    _mode: i32,
) {
    if !api.has_permission(uuid, PERM_USE) {
        host.close_menu(uuid);
        tell(
            host,
            uuid,
            red(format!("Недостаточно прав: нужно право {PERM_USE}.")),
        );
        return;
    }
    match slot {
        11 => {
            shop::open_categories(host, api, uuid);
        }
        13 => {
            auction::open_main(host, api, uuid, 0);
        }
        15 | 20 | 22 => {
            let command = match slot {
                15 => "homes",
                20 => "warps",
                _ => "spawn",
            };
            host.close_menu(uuid);
            if let Some(player) = host.player(uuid) {
                let entity = player.entity();
                let _ = entity.run_command(host, command, PermissionLevel::All);
            }
        }
        24 => {
            let line = format!(
                "&#6B7280» &fБаланс: &#FBBF24{}",
                api.format_balance(api.get_balance(uuid))
            );
            tell(host, uuid, rich(&line));
        }
        _ => {}
    }
}
