//! Server shop: configurable catalog in `[shop]`, category/item chest GUIs, and atomic
//! buy/sell flows through `OverloadAPI` (integer cents, `format_balance`, `eco_transactions`).

use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex, MutexGuard},
};

use mod_api::{
    Command, CommandSource, Flow, HostTransaction, ItemStack, RegisterCommandsEvent,
    RunModCommandEvent, ServerHost, Text,
};

use crate::{
    api::{
        EconomyError, OverloadAPI,
        text::{colored, plain},
    },
    core::{
        config::{LoadResult, OverloadConfig, ShopConfig},
        module::OverloadModule,
    },
    modules::menus::{self, MenuOwner},
};

pub const PERM_SHOP_USE: &str = "overload.shop.use";
pub const PERM_SHOP_ADMIN: &str = "overload.shop.admin";

/// Hub-style centered 3x3 positions on a 5-row chest for up to nine categories.
const ROOT_POSITIONS: [usize; 9] = [11, 13, 15, 20, 22, 24, 29, 31, 33];

#[derive(Clone, Debug)]
struct ShopItem {
    id: String,
    display_name: Option<String>,
    buy_cents: Option<i64>,
    sell_cents: Option<i64>,
}

#[derive(Clone, Debug)]
struct ShopCategory {
    id: String,
    title: String,
    icon: String,
    items: Vec<ShopItem>,
}

#[derive(Clone, Default)]
struct ShopView {
    /// `None` on the category root; `Some(category id)` inside a category.
    category_id: Option<String>,
    /// Click targets: slot -> category id (root) or item id (category menu).
    targets: Vec<(usize, String)>,
    back_slot: Option<usize>,
}

struct ShopState {
    config: ShopConfig,
    catalog: Vec<ShopCategory>,
    menus: HashMap<(u128, i32), ShopView>,
}

impl Default for ShopState {
    fn default() -> Self {
        Self {
            config: ShopConfig::default(),
            catalog: Vec::new(),
            menus: HashMap::new(),
        }
    }
}

static STATE: LazyLock<Mutex<ShopState>> = LazyLock::new(|| Mutex::new(ShopState::default()));

fn state() -> MutexGuard<'static, ShopState> {
    STATE.lock().unwrap_or_else(|error| error.into_inner())
}

fn red(message: impl Into<String>) -> Text {
    colored(message, "red")
}

fn green(message: impl Into<String>) -> Text {
    colored(message, "green")
}

fn yellow(message: impl Into<String>) -> Text {
    colored(message, "yellow")
}

/// Converts a decimal price from config into integer cents without float drift
/// (`10.25` -> `1025`). `0.0` yields `None` (the action is disabled).
fn price_cents(value: f64, allow_zero: bool) -> Result<Option<i64>, String> {
    if !value.is_finite() || value < 0.0 {
        return Err("Цена не может быть отрицательной.".into());
    }
    let cents = (value * 100.0).round();
    if cents > 1_000_000_000_000.0 {
        return Err("Слишком большая цена.".into());
    }
    let cents = cents as i64;
    if cents == 0 {
        if allow_zero {
            return Ok(None);
        }
        return Err("Цена должна быть больше нуля.".into());
    }
    Ok(Some(cents))
}

fn build_catalog(config: &ShopConfig) -> Result<Vec<ShopCategory>, String> {
    let mut catalog = Vec::new();
    for (category_index, category) in config.categories.iter().enumerate() {
        let id = category.id.trim();
        if id.is_empty() {
            return Err(format!(
                "shop.categories[{category_index}]: пустой id категории."
            ));
        }
        let title = category.title.trim();
        let title = if title.is_empty() { id } else { title };
        let icon = category.icon.trim();
        let mut items = Vec::new();
        for (item_index, item) in category.items.iter().enumerate() {
            let item_id = item.id.trim();
            if item_id.is_empty() || !item_id.contains(':') {
                return Err(format!(
                    "shop.categories[{category_index}].items[{item_index}]: некорректный id предмета `{}`.",
                    item.id
                ));
            }
            let buy_cents = price_cents(item.buy_price, true)
                .map_err(|error| format!("{}: {error}", item.id))?;
            let sell_cents = price_cents(item.sell_price, true)
                .map_err(|error| format!("{}: {error}", item.id))?;
            let display_name = {
                let name = item.name.trim();
                (!name.is_empty()).then(|| name.to_owned())
            };
            items.push(ShopItem {
                id: item_id.to_owned(),
                display_name,
                buy_cents,
                sell_cents,
            });
        }
        catalog.push(ShopCategory {
            id: id.to_owned(),
            title: title.to_owned(),
            icon: if icon.is_empty() {
                category
                    .items
                    .first()
                    .map(|item| item.id.trim().to_owned())
                    .unwrap_or_else(|| "minecraft:chest".into())
            } else {
                icon.to_owned()
            },
            items,
        });
    }
    Ok(catalog)
}

fn apply_config(api: &OverloadAPI, config: &ShopConfig) -> Result<usize, String> {
    let catalog = match build_catalog(config) {
        Ok(catalog) => catalog,
        Err(error) => {
            let mut state = state();
            state.config.enabled = false;
            return Err(error);
        }
    };
    let count: usize = catalog.iter().map(|category| category.items.len()).sum();
    let mut state = state();
    state.config = config.clone();
    state.catalog = catalog;
    if !state.config.enabled {
        state.menus.clear();
    }
    let _ = api;
    Ok(count)
}

fn economy_message(error: EconomyError) -> String {
    match error {
        EconomyError::InvalidAmount => "Сумма должна быть больше нуля.".into(),
        EconomyError::SameAccount => "Нельзя переводить деньги самому себе.".into(),
        EconomyError::InsufficientFunds => "Недостаточно средств.".into(),
        EconomyError::Overflow => "Слишком большая сумма.".into(),
        EconomyError::Storage(message) => format!("Ошибка хранилища: {message}"),
    }
}

// --- module --------------------------------------------------------------------------------

pub struct ShopModule;

pub static SHOP: ShopModule = ShopModule;

impl OverloadModule for ShopModule {
    fn name(&self) -> &'static str {
        "shop"
    }

    fn on_enable(&self, api: &OverloadAPI, config: &OverloadConfig) -> Result<(), String> {
        apply_config(api, &config.shop).map(|_| ())
    }

    fn on_disable(&self, _api: &OverloadAPI) {
        let mut state = state();
        state.menus.clear();
    }
}

pub fn register_commands(event: &mut RegisterCommandsEvent<'_>) {
    event.commands.push(Command::new("shop"));
    event.commands.push(Command::new("shop reload"));
}

fn player_uuid(source: &CommandSource) -> Option<u128> {
    match source {
        CommandSource::Player { player, .. } => Some(player.uuid()),
        _ => None,
    }
}

fn is_shop_admin(api: &OverloadAPI, source: &CommandSource) -> bool {
    match source {
        CommandSource::Console { .. } => true,
        CommandSource::Player { player, .. } => api.has_permission(player.uuid(), PERM_SHOP_ADMIN),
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
    if !root.eq_ignore_ascii_case("shop") {
        return Flow::Continue;
    }
    let subcommand = event
        .command
        .literals
        .get(1)
        .map(|literal| literal.to_ascii_lowercase());
    let lines = match subcommand.as_deref() {
        None => match player_uuid(event.source) {
            Some(uuid) => cmd_shop(host, api, uuid),
            None => vec![red("Команда доступна только игроку.")],
        },
        Some("reload") => cmd_reload(host, api, event.source),
        Some(_) => vec![plain("Использование: /shop или /shop reload")],
    };
    for line in lines {
        let _ = host.commands().feedback(line);
    }
    Flow::Cancel
}

fn cmd_shop(host: &mut dyn ServerHost, api: &OverloadAPI, uuid: u128) -> Vec<Text> {
    if !state().config.enabled {
        return vec![yellow("Магазин отключён в конфигурации.")];
    }
    if !api.has_permission(uuid, PERM_SHOP_USE) {
        return vec![red(format!(
            "Недостаточно прав: нужно право {PERM_SHOP_USE}."
        ))];
    }
    if open_categories(host, api, uuid) {
        Vec::new()
    } else {
        vec![red("Не удалось открыть магазин.")]
    }
}

fn cmd_reload(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    source: &CommandSource,
) -> Vec<Text> {
    if !is_shop_admin(api, source) {
        return vec![red(format!(
            "Недостаточно прав: нужно право {PERM_SHOP_ADMIN}."
        ))];
    }
    match crate::core::config::load_or_create(host) {
        LoadResult::Loaded(config) => apply_reload(api, &config.shop),
        LoadResult::Created {
            config,
            write_error,
        } => {
            let mut lines = apply_reload(api, &config.shop);
            if let Some(error) = write_error {
                lines.push(yellow(format!(
                    "Файл конфигурации отсутствовал; применены значения по умолчанию (запись не удалась: {error})."
                )));
            }
            lines
        }
        LoadResult::Fallback { error, .. } => vec![red(format!(
            "Не удалось перечитать config/overload_core/config.toml: {error}. Прежний каталог сохранён."
        ))],
    }
}

fn apply_reload(api: &OverloadAPI, config: &ShopConfig) -> Vec<Text> {
    match apply_config(api, config) {
        Ok(count) => {
            let categories = state().catalog.len();
            vec![green(format!(
                "Каталог магазина перечитан: категорий — {categories}, товаров — {count}."
            ))]
        }
        Err(error) => vec![red(format!(
            "Ошибка каталога магазина: {error}"
        ))],
    }
}

// --- menu building -------------------------------------------------------------------------

struct BuiltMenu {
    rows: u8,
    title: Text,
    items: Vec<Option<ItemStack>>,
    targets: Vec<(usize, String)>,
    back_slot: Option<usize>,
}

fn category_item_name(host: &dyn ServerHost, item: &ShopItem) -> String {
    if let Some(name) = &item.display_name {
        return name.clone();
    }
    menus::item_name_by_id(host, &item.id)
}

fn build_root_menu(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    uuid: u128,
) -> Option<BuiltMenu> {
    let catalog = state().catalog.clone();
    let balance = api.format_balance(api.get_balance(uuid));
    let mut items: Vec<Option<ItemStack>> = vec![None; 45];
    let mut targets = Vec::new();
    for (index, category) in catalog.iter().enumerate() {
        let Some(&slot) = ROOT_POSITIONS.get(index) else {
            break;
        };
        let mut stack = menus::item_stack(host, &category.icon, 1).or_else(|| {
            category
                .items
                .first()
                .and_then(|item| menus::item_stack(host, &item.id, 1))
        })?;
        let min_buy = category
            .items
            .iter()
            .filter_map(|item| item.buy_cents)
            .min();
        let name = menus::item_text(&format!("&#FFB300{}", category.title));
        let buy_lore = match min_buy {
            Some(cents) => format!(
                "&7Покупка от: &#FBBF24{}",
                api.format_balance(cents)
            ),
            None => "&7Покупка: &8недоступна".to_owned(),
        };
        let balance_lore = format!("&7Баланс: &#FBBF24{balance}");
        let lore_sources = [
            format!("&7Товаров: &f{}", category.items.len()),
            buy_lore,
            balance_lore,
            " ".to_owned(),
            "&8ЛКМ — открыть".to_owned(),
        ];
        let lore: Vec<Text> = lore_sources
            .iter()
            .map(|line| menus::item_text(line))
            .collect();
        stack.set_display(host, Some(&name), &lore).ok()?;
        items[slot] = Some(stack);
        targets.push((slot, category.id.clone()));
    }
    Some(BuiltMenu {
        rows: 5,
        title: menus::title("МАГАЗИН"),
        items,
        targets,
        back_slot: None,
    })
}

fn build_category_menu(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    uuid: u128,
    category: &ShopCategory,
) -> Option<BuiltMenu> {
    let config = state().config.clone();
    let buy_qty = config.buy_quantity.max(1);
    let sell_qty = config.sell_quantity.max(1);
    let content_rows = category.items.len().max(1).div_ceil(9).clamp(1, 5);
    let rows = ((content_rows + 1).clamp(3, 6)) as u8;
    let capacity = (usize::from(rows) - 1) * 9;
    let mut items: Vec<Option<ItemStack>> = vec![None; usize::from(rows) * 9];
    let mut targets = Vec::new();
    let balance = api.format_balance(api.get_balance(uuid));
    for (index, item) in category.items.iter().take(capacity).enumerate() {
        let Some(mut stack) = menus::item_stack(host, &item.id, 1) else {
            continue;
        };
        let display_name = category_item_name(host, item);
        let name = menus::item_text(&format!("&#E5E7EB{display_name}"));
        let buy_line = match item.buy_cents {
            Some(cents) => format!(
                "&7Покупка: &#FBBF24{} &8x{buy_qty}",
                api.format_balance(cents)
            ),
            None => "&8Покупка отключена".to_owned(),
        };
        let sell_line = match item.sell_cents {
            Some(cents) => format!(
                "&7Продажа: &#A7F3D0{} &8x{sell_qty}",
                api.format_balance(cents)
            ),
            None => "&8Продажа отключена".to_owned(),
        };
        let mut lore_sources = vec![
            buy_line,
            sell_line,
            format!("&7Баланс: &#FBBF24{balance}"),
            " ".to_owned(),
        ];
        if item.buy_cents.is_some() {
            lore_sources.push(format!("&8ЛКМ — купить x{buy_qty}"));
        }
        if item.sell_cents.is_some() {
            lore_sources.push(format!("&8ПКМ — продать x{sell_qty}"));
        }
        let lore: Vec<Text> = lore_sources
            .iter()
            .map(|line| menus::item_text(line))
            .collect();
        stack.set_display(host, Some(&name), &lore).ok()?;
        items[index] = Some(stack);
        targets.push((index, item.id.clone()));
    }
    let nav_start = (usize::from(rows) - 1) * 9;
    let back_slot = nav_start;
    items[back_slot] = menus::icon(
        host,
        "minecraft:arrow",
        "&#E5E7EB‹ Назад",
        &["&8К категориям"],
    );
    Some(BuiltMenu {
        rows,
        title: menus::title(&category.title.to_uppercase()),
        items,
        targets,
        back_slot: Some(back_slot),
    })
}

/// Opens the shop category root (used by `/shop` and the hub button).
pub fn open_categories(host: &mut dyn ServerHost, api: &OverloadAPI, uuid: u128) -> bool {
    if !state().config.enabled {
        menus::tell(host, uuid, yellow("Магазин отключён в конфигурации."));
        return false;
    }
    if !api.has_permission(uuid, PERM_SHOP_USE) {
        menus::tell(
            host,
            uuid,
            red(format!("Недостаточно прав: нужно право {PERM_SHOP_USE}.")),
        );
        return false;
    }
    let Some(built) = build_root_menu(host, api, uuid) else {
        menus::tell(host, uuid, red("Не удалось открыть магазин."));
        return false;
    };
    match menus::open_menu(
        host,
        uuid,
        MenuOwner::Shop,
        built.rows,
        built.title,
        built.items,
    ) {
        Some(window) => {
            state().menus.insert(
                (uuid, window),
                ShopView {
                    category_id: None,
                    targets: built.targets,
                    back_slot: None,
                },
            );
            true
        }
        None => {
            menus::tell(host, uuid, red("Не удалось открыть магазин."));
            false
        }
    }
}

fn open_category(host: &mut dyn ServerHost, api: &OverloadAPI, uuid: u128, category_id: &str) {
    let Some(category) = state()
        .catalog
        .iter()
        .find(|category| category.id == category_id)
        .cloned()
    else {
        menus::tell(host, uuid, yellow("Категория больше не существует."));
        open_categories(host, api, uuid);
        return;
    };
    let Some(built) = build_category_menu(host, api, uuid, &category) else {
        menus::tell(host, uuid, red("Не удалось открыть категорию."));
        return;
    };
    match menus::open_menu(
        host,
        uuid,
        MenuOwner::Shop,
        built.rows,
        built.title,
        built.items,
    ) {
        Some(window) => {
            state().menus.insert(
                (uuid, window),
                ShopView {
                    category_id: Some(category.id.clone()),
                    targets: built.targets,
                    back_slot: built.back_slot,
                },
            );
        }
        None => menus::tell(host, uuid, red("Не удалось открыть категорию.")),
    }
}

fn refresh_category(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    uuid: u128,
    window: i32,
    category_id: &str,
) {
    let Some(category) = state()
        .catalog
        .iter()
        .find(|category| category.id == category_id)
        .cloned()
    else {
        return;
    };
    let Some(built) = build_category_menu(host, api, uuid, &category) else {
        return;
    };
    if menus::refresh_items(host, uuid, window, built.items) {
        if let Some(view) = state().menus.get_mut(&(uuid, window)) {
            view.targets = built.targets;
            view.back_slot = built.back_slot;
        }
    }
}

// --- click handling ------------------------------------------------------------------------

pub fn on_menu_closed(uuid: u128, window: i32) {
    state().menus.remove(&(uuid, window));
}

pub fn on_menu_click(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    uuid: u128,
    window: i32,
    slot: i32,
    button: i32,
    mode: i32,
) {
    if !state().config.enabled {
        return;
    }
    let Some(view) = state().menus.get(&(uuid, window)).cloned() else {
        return;
    };
    let is_left = mode == 1 || (mode == 0 && button == 0);
    let is_right = mode == 0 && button == 1;
    if !is_left && !is_right {
        return;
    }
    if slot < 0 {
        return;
    }
    let slot = slot as usize;
    if view.back_slot == Some(slot) {
        open_categories(host, api, uuid);
        return;
    }
    let Some((_, target)) = view
        .targets
        .iter()
        .find(|(target_slot, _)| *target_slot == slot)
        .cloned()
    else {
        return;
    };
    if view.category_id.is_none() {
        open_category(host, api, uuid, &target);
        return;
    }
    if !api.has_permission(uuid, PERM_SHOP_USE) {
        menus::tell(
            host,
            uuid,
            red(format!("Недостаточно прав: нужно право {PERM_SHOP_USE}.")),
        );
        return;
    }
    let Some((category_id, item)) = state().catalog.iter().find_map(|category| {
        category
            .items
            .iter()
            .find(|item| item.id == target)
            .map(|item| (category.id.clone(), item.clone()))
    }) else {
        menus::tell(host, uuid, yellow("Товар больше не продаётся."));
        return;
    };
    let message = if is_left {
        buy_item(host, api, uuid, &item)
    } else {
        sell_item(host, api, uuid, &item)
    };
    menus::tell(host, uuid, message);
    refresh_category(host, api, uuid, window, &category_id);
}

// --- transactions --------------------------------------------------------------------------

fn buy_item(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    uuid: u128,
    item: &ShopItem,
) -> Text {
    let Some(unit_cents) = item.buy_cents else {
        return red("Покупка этого товара отключена.");
    };
    let quantity = state().config.buy_quantity.max(1);
    let Some(total_cents) = unit_cents.checked_mul(i64::from(quantity)) else {
        return red("Слишком большая сумма.");
    };
    let Some(template) = menus::item_stack(host, &item.id, 1) else {
        return red("Товар недоступен в этом мире.");
    };
    let display_name = category_item_name(host, item);
    let balance = api.get_balance(uuid);
    if balance < total_cents {
        return red(format!(
            "Недостаточно средств: нужно {}, у вас {}.",
            api.format_balance(total_cents),
            api.format_balance(balance)
        ));
    }
    let Some(player) = host.player(uuid) else {
        return red("Игрок не в сети.");
    };
    let mut give = template.clone();
    if give.set_count(quantity).is_err() {
        return red("Некорректное количество товара.");
    }
    let slots = menus::main_inventory(host, player);
    let max_stack = menus::stack_limit(host, &template);
    let Some(planned) = menus::add_updates(&slots, &give, max_stack) else {
        return red("Недостаточно места в инвентаре.");
    };
    let reason = format!("shop buy {} x{}", item.id, quantity);
    let outcome: Result<i64, String> = host.transaction(|host, _tx| {
        let Some(player) = host.player(uuid) else {
            return Err("Игрок не в сети.".to_owned());
        };
        menus::apply_updates(host, player, &planned)
            .map_err(|_| "Не удалось изменить инвентарь.".to_owned())?;
        api.withdraw(uuid, total_cents, &reason)
            .map_err(economy_message)
    });
    match outcome {
        Ok(new_balance) => green(format!(
            "Куплено: {display_name} x{quantity} за {}. Баланс: {}.",
            api.format_balance(total_cents),
            api.format_balance(new_balance)
        )),
        Err(error) => red(error),
    }
}

fn sell_item(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    uuid: u128,
    item: &ShopItem,
) -> Text {
    let Some(unit_cents) = item.sell_cents else {
        return red("Продажа этого товара отключена.");
    };
    let quantity = state().config.sell_quantity.max(1);
    let Some(total_cents) = unit_cents.checked_mul(i64::from(quantity)) else {
        return red("Слишком большая сумма.");
    };
    let Some(template) = menus::item_stack(host, &item.id, 1) else {
        return red("Товар недоступен в этом мире.");
    };
    let display_name = category_item_name(host, item);
    let Some(player) = host.player(uuid) else {
        return red("Игрок не в сети.");
    };
    let slots = menus::main_inventory(host, player);
    let Some(planned) = menus::remove_updates(&slots, &template, quantity) else {
        return red(format!(
            "В инвентаре недостаточно предметов: нужно {display_name} x{quantity}."
        ));
    };
    let reason = format!("shop sell {} x{}", item.id, quantity);
    let outcome: Result<i64, String> = host.transaction(|host, _tx| {
        let Some(player) = host.player(uuid) else {
            return Err("Игрок не в сети.".to_owned());
        };
        menus::apply_updates(host, player, &planned)
            .map_err(|_| "Не удалось изменить инвентарь.".to_owned())?;
        api.deposit(uuid, total_cents, &reason)
            .map_err(economy_message)
    });
    match outcome {
        Ok(new_balance) => green(format!(
            "Продано: {display_name} x{quantity} за {}. Баланс: {}.",
            api.format_balance(total_cents),
            api.format_balance(new_balance)
        )),
        Err(error) => red(error),
    }
}
