//! Server shop: full catalog in `config/overload_core/shop.toml`, paginated category GUIs,
//! per-item quantity/confirmation window with mode toggle and "sell all", native recipe
//! anti-arbitrage guard and optional shop tax. All money moves through `OverloadAPI` in integer
//! cents (`format_balance` for display, `eco_transactions` records).

mod catalog;
mod craft_guard;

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
        auth::{Actor, Target, trusted_core_actor},
        config::{LoadResult, ShopConfig},
        module::OverloadModule,
    },
    modules::menus::{self, MenuOwner},
};

pub const PERM_SHOP_USE: &str = "overload.shop.use";
pub const PERM_SHOP_ADMIN: &str = "overload.shop.admin";

const ROOT_ROWS: u8 = 5;
/// Centered positions for up to nine category buttons on the 5-row root menu.
const ROOT_POSITIONS: [usize; 9] = [11, 13, 15, 20, 22, 24, 31, 29, 33];

const CATEGORY_ROWS: u8 = 6;
const PAGE_SIZE: usize = 45;
const CAT_PREV: usize = 45;
const CAT_BACK: usize = 49;
const CAT_NEXT: usize = 53;

const TRADE_ROWS: u8 = 5;
const TRADE_MINUS_64: usize = 11;
const TRADE_MINUS_16: usize = 12;
const TRADE_MINUS_1: usize = 13;
const TRADE_PLUS_1: usize = 15;
const TRADE_PLUS_16: usize = 16;
const TRADE_PLUS_64: usize = 17;
const TRADE_CENTER: usize = 22;
const TRADE_QUICK: usize = 29;
const TRADE_TOGGLE: usize = 31;
const TRADE_BACK: usize = 39;
const TRADE_CONFIRM: usize = 41;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TradeMode {
    Buy,
    Sell,
}

impl TradeMode {
    fn other(self) -> Self {
        match self {
            Self::Buy => Self::Sell,
            Self::Sell => Self::Buy,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Buy => "Покупка",
            Self::Sell => "Продажа",
        }
    }

    fn color(self) -> &'static str {
        match self {
            Self::Buy => "&#FFB300",
            Self::Sell => "&#A7F3D0",
        }
    }
}

#[derive(Clone, Debug)]
struct TradeView {
    category_id: String,
    category_page: usize,
    item_id: String,
    mode: TradeMode,
    qty: u32,
}

#[derive(Clone, Debug)]
enum ShopView {
    Root {
        targets: Vec<(usize, String)>,
    },
    Category {
        category_id: String,
        page: usize,
        targets: Vec<(usize, String)>,
    },
    Trade(TradeView),
}

struct ShopState {
    config: ShopConfig,
    catalog: Vec<ShopCategory>,
    menus: HashMap<(u128, i32), ShopView>,
    catalog_loaded: bool,
    load_error: Option<String>,
}

impl Default for ShopState {
    fn default() -> Self {
        Self {
            config: ShopConfig::default(),
            catalog: Vec::new(),
            menus: HashMap::new(),
            catalog_loaded: false,
            load_error: None,
        }
    }
}

static STATE: LazyLock<Mutex<ShopState>> = LazyLock::new(|| Mutex::new(ShopState::default()));

fn state() -> MutexGuard<'static, ShopState> {
    STATE.lock().unwrap_or_else(|error| error.into_inner())
}

pub fn is_enabled() -> bool {
    state().config.enabled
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

fn validate_shop_config(config: &ShopConfig) -> Result<(), String> {
    if !config.tax_percent.is_finite() || !(0.0..100.0).contains(&config.tax_percent) {
        return Err("shop.tax_percent должен быть в диапазоне 0..100 (не включая 100)".into());
    }
    Ok(())
}

fn trim_percent(value: f64) -> String {
    if (value - value.round()).abs() < 0.001 {
        format!("{}", value.round() as i64)
    } else {
        format!("{value:.2}")
    }
}

fn tax_amount(base_cents: i64, tax_percent: f64) -> i64 {
    if !tax_percent.is_finite() || tax_percent <= 0.0 || base_cents <= 0 {
        return 0;
    }
    let percent = tax_percent.clamp(0.0, 100.0);
    (((base_cents as f64) * percent / 100.0).round() as i64).clamp(0, base_cents)
}

#[derive(Clone, Copy, Debug)]
struct Totals {
    unit_cents: i64,
    #[allow(dead_code)]
    base_cents: i64,
    tax_cents: i64,
    total_cents: i64,
}

fn totals_for(item: &ShopItem, mode: TradeMode, qty: u32, tax_percent: f64) -> Option<Totals> {
    let unit = match mode {
        TradeMode::Buy => item.buy_cents?,
        TradeMode::Sell => item.sell_cents?,
    };
    let base = unit.checked_mul(i64::from(qty.max(1)))?;
    let tax = tax_amount(base, tax_percent);
    let total = match mode {
        TradeMode::Buy => base.checked_add(tax)?,
        TradeMode::Sell => base.saturating_sub(tax),
    };
    Some(Totals {
        unit_cents: unit,
        base_cents: base,
        tax_cents: tax,
        total_cents: total,
    })
}

fn economy_message(error: EconomyError) -> String {
    match error {
        EconomyError::Forbidden => "Недостаточно прав.".into(),
        EconomyError::InvalidAmount => "Сумма должна быть больше нуля.".into(),
        EconomyError::SameAccount => "Нельзя переводить деньги самому себе.".into(),
        EconomyError::InsufficientFunds => "Недостаточно средств.".into(),
        EconomyError::Overflow => "Слишком большая сумма.".into(),
        EconomyError::Storage(message) => format!("Ошибка хранилища: {message}"),
    }
}

fn find_item(catalog: &[ShopCategory], item_id: &str) -> Option<ShopItem> {
    catalog
        .iter()
        .flat_map(|category| category.items.iter())
        .find(|item| item.id == item_id)
        .cloned()
}

fn category_item_name(host: &dyn ServerHost, item: &ShopItem) -> String {
    item.display_name
        .clone()
        .unwrap_or_else(|| menus::item_name_by_id(host, &item.id))
}

// --- catalog loading and logging -----------------------------------------------------------

fn log_warnings(host: &mut dyn ServerHost, api: &OverloadAPI, warnings: &[String]) {
    for warning in warnings {
        api.logger().warn(host, warning.clone());
    }
}

fn ensure_catalog(host: &mut dyn ServerHost, api: &OverloadAPI) {
    if state().catalog_loaded {
        return;
    }
    let config = state().config.clone();
    if !config.enabled {
        return;
    }
    match catalog::load_catalog(host, api, &config) {
        Ok(loaded) => {
            let created = loaded.created;
            let warnings = loaded.warnings.clone();
            let (categories, items) = catalog::catalog_counts(&loaded.catalog);
            let recipes = loaded.recipes_checked;
            let native = loaded.native_recipes;
            log_warnings(host, api, &warnings);
            if created {
                api.logger().info(
                    host,
                    format!(
                        "shop: создан каталог config/{} из встроенного набора",
                        catalog::SHOP_CATALOG_FILE
                    ),
                );
            }
            api.logger().info(
                host,
                format!(
                    "shop: каталог загружен: {categories} категорий, {items} товаров, рецептов проверено — {recipes} ({})",
                    if native {
                        "нативные рецепты Horizon"
                    } else {
                        "встроенная таблица"
                    }
                ),
            );
            let mut state = state();
            if state.config.enabled {
                state.config = config;
                state.catalog = loaded.catalog;
                state.catalog_loaded = true;
                state.load_error = None;
            }
        }
        Err(error) => {
            let mut state = state();
            state.catalog_loaded = true;
            state.load_error = Some(error.clone());
            drop(state);
            api.logger().error(host, format!("shop: {error}"));
        }
    }
}

// --- module --------------------------------------------------------------------------------

pub struct ShopModule;

pub static SHOP: ShopModule = ShopModule;
fn shop_actor() -> Actor {
    crate::runtime()
        .and_then(|rt| {
            let ctx = rt.registry().context_for_module(&SHOP)?;
            rt.registry().actor_from_context(&ctx)
        })
        .unwrap_or_else(trusted_core_actor)
}

impl OverloadModule for ShopModule {
    fn name(&self) -> &'static str {
        "shop"
    }

    fn required_capabilities(&self) -> &'static [crate::core::module::Capability] {
        &[
            crate::core::module::Capability::EconomyRead,
            crate::core::module::Capability::EconomyModify,
        ]
    }

    fn is_config_enabled(&self, config: &crate::core::config::OverloadConfig) -> bool {
        config.shop.enabled
    }

    fn dependencies(&self) -> &'static [&'static str] {
        &["economy"]
    }

    fn on_enable(
        &self,
        _api: &OverloadAPI,
        config: &crate::core::config::OverloadConfig,
    ) -> Result<(), String> {
        if let Err(error) = validate_shop_config(&config.shop) {
            state().config.enabled = false;
            return Err(error);
        }
        let mut state = state();
        state.config = config.shop.clone();
        state.catalog_loaded = false;
        state.load_error = None;
        if !state.config.enabled {
            state.menus.clear();
        }
        Ok(())
    }

    fn on_disable(&self, _api: &OverloadAPI) {
        let mut state = state();
        state.menus.clear();
        state.catalog_loaded = false;
    }

    fn on_tick(
        &self,
        host: &mut dyn ServerHost,
        api: &OverloadAPI,
        _config: &crate::core::config::OverloadConfig,
    ) {
        if state().config.enabled {
            ensure_catalog(host, api);
        }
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
            Some(uuid) => {
                open_categories(host, api, uuid);
                Vec::new()
            }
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

fn cmd_reload(host: &mut dyn ServerHost, api: &OverloadAPI, source: &CommandSource) -> Vec<Text> {
    if !is_shop_admin(api, source) {
        return vec![red(format!(
            "Недостаточно прав: нужно право {PERM_SHOP_ADMIN}."
        ))];
    }
    let mut extra_note = None;
    let candidate = match crate::core::config::load_or_create(host) {
        LoadResult::Loaded { config, .. } => config.shop,
        LoadResult::Created {
            config,
            write_error,
            ..
        } => {
            if let Some(error) = write_error {
                extra_note = Some(format!(
                    "Файл конфигурации отсутствовал; применены значения по умолчанию (запись не удалась: {error})."
                ));
            }
            config.shop
        }
        LoadResult::Fallback { error, .. } => {
            return vec![red(format!(
                "Не удалось перечитать config/overload_core/config.toml: {error}. Прежние настройки и каталог сохранены."
            ))];
        }
    };
    if let Err(error) = validate_shop_config(&candidate) {
        return vec![red(format!("Ошибка секции [shop]: {error}"))];
    }
    match catalog::load_catalog(host, api, &candidate) {
        Ok(loaded) => {
            let created = loaded.created;
            let violations = loaded.violations;
            let recipes = loaded.recipes_checked;
            let native = loaded.native_recipes;
            let warnings_count = loaded.warnings.len();
            let (categories, items) = catalog::catalog_counts(&loaded.catalog);
            log_warnings(host, api, &loaded.warnings);
            {
                let mut state = state();
                state.config = candidate;
                state.catalog = loaded.catalog;
                state.catalog_loaded = true;
                state.load_error = None;
            }
            let mut lines = vec![green(format!(
                "Каталог магазина перечитан: категорий — {categories}, товаров — {items}, рецептов проверено — {recipes} ({}); анти-арбитраж исправил цен — {violations}.",
                if native {
                    "нативные рецепты Horizon"
                } else {
                    "встроенная таблица"
                }
            ))];
            if violations > 0 {
                lines.push(yellow(format!(
                    "Анти-арбитраж скорректировал {violations} цен(ы); точные названия предметов выведены в лог сервера."
                )));
            }
            if warnings_count > violations {
                lines.push(yellow(
                    "Замечания по каталогу (неизвестные предметы/дубликаты) выведены в лог сервера.",
                ));
            }
            if created {
                lines.push(yellow(format!(
                    "Файл config/{} отсутствовал и создан заново.",
                    catalog::SHOP_CATALOG_FILE
                )));
            }
            if let Some(note) = extra_note {
                lines.push(yellow(note));
            }
            lines
        }
        Err(error) => vec![red(format!(
            "Не удалось перечитать каталог магазина: {error}. Прежний каталог сохранён."
        ))],
    }
}

// --- menu building -------------------------------------------------------------------------

struct BuiltMenu {
    rows: u8,
    title: Text,
    items: Vec<Option<ItemStack>>,
    targets: Vec<(usize, String)>,
}

fn build_root_menu(host: &mut dyn ServerHost, api: &OverloadAPI, uuid: u128) -> Option<BuiltMenu> {
    let catalog = state().catalog.clone();
    let balance = api.format_balance(api.get_balance_unchecked(uuid));
    let mut items: Vec<Option<ItemStack>> = vec![None; usize::from(ROOT_ROWS) * 9];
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
            Some(cents) => format!("&7Покупка от: &#FBBF24{}", api.format_balance(cents)),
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
        rows: ROOT_ROWS,
        title: menus::title("МАГАЗИН"),
        items,
        targets,
    })
}

fn build_category_menu(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    uuid: u128,
    category: &ShopCategory,
    page: usize,
) -> Option<BuiltMenu> {
    let config = state().config.clone();
    let tax = config.tax_percent;
    let rows = CATEGORY_ROWS;
    let pages = category.items.len().max(1).div_ceil(PAGE_SIZE);
    let page = page.min(pages.saturating_sub(1));
    let mut items: Vec<Option<ItemStack>> = vec![None; usize::from(rows) * 9];
    let mut targets = Vec::new();
    let balance = api.format_balance(api.get_balance_unchecked(uuid));
    for (offset, item) in category
        .items
        .iter()
        .skip(page * PAGE_SIZE)
        .take(PAGE_SIZE)
        .enumerate()
    {
        let Some(mut stack) = menus::item_stack(host, &item.id, 1) else {
            continue;
        };
        let display_name = category_item_name(host, item);
        let name = menus::item_text(&format!("&#E5E7EB{display_name}"));
        let buy_line = match item.buy_cents {
            Some(cents) => format!("&7Покупка: &#FBBF24{}", api.format_balance(cents)),
            None => "&8Покупка отключена".to_owned(),
        };
        let sell_line = match item.sell_cents {
            Some(cents) => format!("&7Продажа: &#A7F3D0{}", api.format_balance(cents)),
            None => "&8Продажа отключена".to_owned(),
        };
        let mut lore_sources = vec![
            buy_line,
            sell_line,
            format!("&7Баланс: &#FBBF24{balance}"),
            " ".to_owned(),
        ];
        if item.buy_cents.is_some() {
            lore_sources.push("&8ЛКМ — купить".to_owned());
        }
        if item.sell_cents.is_some() {
            lore_sources.push("&8ПКМ — продать".to_owned());
        }
        if tax > 0.0 {
            lore_sources.push(format!("&8Налог магазина: {}%", trim_percent(tax)));
        }
        let lore: Vec<Text> = lore_sources
            .iter()
            .map(|line| menus::item_text(line))
            .collect();
        stack.set_display(host, Some(&name), &lore).ok()?;
        items[offset] = Some(stack);
        targets.push((offset, item.id.clone()));
    }
    if page > 0 {
        items[CAT_PREV] = menus::icon(
            host,
            "minecraft:arrow",
            "&#E5E7EB‹ Назад",
            &["&8Предыдущая страница"],
        );
    }
    items[CAT_BACK] = menus::icon(
        host,
        "minecraft:chest",
        "&#FFB300Категории",
        &["&7К списку категорий"],
    );
    if page + 1 < pages {
        items[CAT_NEXT] = menus::icon(
            host,
            "minecraft:arrow",
            "&#E5E7EBВперёд ›",
            &["&8Следующая страница"],
        );
    }
    Some(BuiltMenu {
        rows,
        title: menus::title(&category.title.to_uppercase()),
        items,
        targets,
    })
}

fn build_trade_menu(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    uuid: u128,
    view: &TradeView,
) -> Option<BuiltMenu> {
    let item = find_item(&state().catalog, &view.item_id)?;
    let config = state().config.clone();
    let tax = config.tax_percent;
    let display_name = category_item_name(host, &item);
    let qty = view.qty.max(1);
    let mut items: Vec<Option<ItemStack>> = vec![None; usize::from(TRADE_ROWS) * 9];
    let totals = totals_for(&item, view.mode, qty, tax);
    if let Some(mut center) = menus::item_stack(host, &item.id, qty.min(9999)) {
        let mut lore_sources: Vec<String> = Vec::new();
        lore_sources.push(format!(
            "&7Режим: {}{}",
            view.mode.color(),
            view.mode.label()
        ));
        lore_sources.push(format!("&7Количество: &#FBBF24{qty} шт."));
        match totals {
            Some(totals) => {
                lore_sources.push(format!(
                    "&7Цена за 1 шт.: &#FBBF24{}",
                    api.format_balance(totals.unit_cents)
                ));
                if totals.tax_cents > 0 {
                    lore_sources.push(format!(
                        "&7Налог ({}%): {}{}",
                        trim_percent(tax),
                        view.mode.color(),
                        api.format_balance(totals.tax_cents)
                    ));
                }
                lore_sources.push(format!(
                    "&7Итого: &#FBBF24{}",
                    api.format_balance(totals.total_cents)
                ));
            }
            None => lore_sources.push("&cОперация недоступна".to_owned()),
        }
        lore_sources.push(" ".to_owned());
        match view.mode {
            TradeMode::Buy => {
                let balance_cents = api.get_balance_unchecked(uuid);
                let balance_text = api.format_balance(balance_cents);
                if let Some(totals) = totals {
                    if balance_cents < totals.total_cents {
                        lore_sources
                            .push(format!("&cНедостаточно средств (баланс {balance_text})"));
                    }
                }
                if let Some(player) = host.player(uuid) {
                    if let Some(template) = menus::item_stack(host, &item.id, 1) {
                        let slots = menus::main_inventory(host, player);
                        let capacity = menus::fit_capacity(host, &slots, &template);
                        if capacity < qty {
                            lore_sources.push(format!("&cНедостаточно места (можно {capacity})"));
                        }
                    }
                }
                lore_sources.push(format!("&7Баланс: &#FBBF24{balance_text}"));
            }
            TradeMode::Sell => {
                if item.sell_cents.is_none() {
                    lore_sources.push("&cПродажа отключена".to_owned());
                } else if let Some(player) = host.player(uuid) {
                    if let Some(template) = menus::item_stack(host, &item.id, 1) {
                        let slots = menus::main_inventory(host, player);
                        let have = menus::count_matching(&slots, &template);
                        if have < qty {
                            lore_sources
                                .push(format!("&cНедостаточно предметов (в наличии {have})"));
                        }
                        lore_sources.push(format!("&7В инвентаре: &#E5E7EB{have} шт."));
                    }
                }
                let balance_text = api.format_balance(api.get_balance_unchecked(uuid));
                lore_sources.push(format!("&7Баланс: &#FBBF24{balance_text}"));
            }
        }
        lore_sources.push(" ".to_owned());
        let hint = if view.mode == TradeMode::Buy {
            "&8Кнопки: −64/−16/−1 и +1/+16/+64"
        } else {
            "&8Кнопки: −64/−16/−1 и +1/+16/+64"
        };
        lore_sources.push(hint.to_owned());
        let name = menus::item_text(&format!("&#E5E7EB{display_name} &#9CA3AF×{qty}"));
        let lore: Vec<Text> = lore_sources
            .iter()
            .map(|line| menus::item_text(line))
            .collect();
        center.set_display(host, Some(&name), &lore).ok()?;
        items[TRADE_CENTER] = Some(center);
    }
    items[TRADE_MINUS_64] = menus::icon(
        host,
        "minecraft:red_stained_glass_pane",
        "&#EF4444−64",
        &["&8Уменьшить количество на 64"],
    );
    items[TRADE_MINUS_16] = menus::icon(
        host,
        "minecraft:red_stained_glass_pane",
        "&#EF4444−16",
        &["&8Уменьшить количество на 16"],
    );
    items[TRADE_MINUS_1] = menus::icon(
        host,
        "minecraft:red_stained_glass_pane",
        "&#EF4444−1",
        &["&8Уменьшить количество на 1"],
    );
    items[TRADE_PLUS_1] = menus::icon(
        host,
        "minecraft:lime_stained_glass_pane",
        "&#22C55E+1",
        &["&8Увеличить количество на 1"],
    );
    items[TRADE_PLUS_16] = menus::icon(
        host,
        "minecraft:lime_stained_glass_pane",
        "&#22C55E+16",
        &["&8Увеличить количество на 16"],
    );
    items[TRADE_PLUS_64] = menus::icon(
        host,
        "minecraft:lime_stained_glass_pane",
        "&#22C55E+64",
        &["&8Увеличить количество на 64"],
    );
    if view.mode == TradeMode::Buy {
        items[TRADE_QUICK] = menus::icon(
            host,
            "minecraft:hopper",
            "&#FFB300Купить максимум",
            &["&7Выбрать максимально доступное количество"],
        );
    } else {
        items[TRADE_QUICK] = menus::icon(
            host,
            "minecraft:chest",
            "&#A7F3D0Продать всё",
            &["&7Продать все подходящие предметы из инвентаря"],
        );
    }
    let other = view.mode.other();
    let other_available = match other {
        TradeMode::Buy => item.buy_cents.is_some(),
        TradeMode::Sell => item.sell_cents.is_some(),
    };
    let current_line = format!(
        "&7Текущий режим: {}{}",
        view.mode.color(),
        view.mode.label()
    );
    let toggle_line = if other_available {
        format!("&7Переключить на: {}{}", other.color(), other.label())
    } else {
        format!("&c{} отключён(а)", other.label())
    };
    items[TRADE_TOGGLE] = menus::icon(
        host,
        "minecraft:lever",
        "&#FFB300Покупка ↔ Продажа",
        &[
            current_line.as_str(),
            toggle_line.as_str(),
            "&8Нажмите, чтобы переключить",
        ],
    );
    items[TRADE_BACK] = menus::icon(
        host,
        "minecraft:gray_concrete",
        "&#9CA3AFНазад",
        &["&8Вернуться в категорию"],
    );
    let confirm_lore = match totals {
        Some(totals) => format!(
            "&7{} {qty} шт. за &#FBBF24{}",
            if view.mode == TradeMode::Buy {
                "Купить"
            } else {
                "Продать"
            },
            api.format_balance(totals.total_cents)
        ),
        None => "&cОперация недоступна".to_owned(),
    };
    items[TRADE_CONFIRM] = menus::icon(
        host,
        "minecraft:lime_concrete",
        "&#22C55EПодтвердить",
        &[confirm_lore.as_str()],
    );
    Some(BuiltMenu {
        rows: TRADE_ROWS,
        title: menus::title("МАГАЗИН"),
        items,
        targets: Vec::new(),
    })
}

// --- open/refresh --------------------------------------------------------------------------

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
    ensure_catalog(host, api);
    {
        let state = state();
        if let Some(error) = &state.load_error {
            let error = error.clone();
            drop(state);
            menus::tell(
                host,
                uuid,
                red(format!("Каталог магазина недоступен: {error}")),
            );
            return false;
        }
        if state.catalog.is_empty() {
            menus::tell(host, uuid, red("Каталог магазина пуст."));
            return false;
        }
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
                ShopView::Root {
                    targets: built.targets,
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

fn open_category(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    uuid: u128,
    category_id: &str,
    page: usize,
) -> bool {
    if !state().config.enabled {
        menus::tell(host, uuid, yellow("Магазин отключён в конфигурации."));
        return false;
    }
    ensure_catalog(host, api);
    let Some(category) = state()
        .catalog
        .iter()
        .find(|category| category.id == category_id)
        .cloned()
    else {
        menus::tell(host, uuid, yellow("Категория больше не существует."));
        return open_categories(host, api, uuid);
    };
    let pages = category.items.len().max(1).div_ceil(PAGE_SIZE);
    let page = page.min(pages.saturating_sub(1));
    let Some(built) = build_category_menu(host, api, uuid, &category, page) else {
        menus::tell(host, uuid, red("Не удалось открыть категорию."));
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
                ShopView::Category {
                    category_id: category.id.clone(),
                    page,
                    targets: built.targets,
                },
            );
            true
        }
        None => {
            menus::tell(host, uuid, red("Не удалось открыть категорию."));
            false
        }
    }
}

fn open_trade(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    uuid: u128,
    category_id: &str,
    category_page: usize,
    item_id: &str,
    mode: TradeMode,
) -> bool {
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
    ensure_catalog(host, api);
    let Some(item) = find_item(&state().catalog, item_id) else {
        menus::tell(host, uuid, yellow("Товар больше не продаётся."));
        open_category(host, api, uuid, category_id, category_page);
        return false;
    };
    let available = match mode {
        TradeMode::Buy => item.buy_cents.is_some(),
        TradeMode::Sell => item.sell_cents.is_some(),
    };
    if !available {
        menus::tell(
            host,
            uuid,
            red(match mode {
                TradeMode::Buy => "Покупка этого товара отключена.",
                TradeMode::Sell => "Продажа этого товара отключена.",
            }),
        );
        return false;
    }
    let config = state().config.clone();
    let initial = match mode {
        TradeMode::Buy => config.buy_quantity.max(1),
        TradeMode::Sell => config.sell_quantity.max(1),
    };
    let limit = match mode {
        TradeMode::Buy => buy_limit(host, api, uuid, &item),
        TradeMode::Sell => sell_limit(host, uuid, &item),
    };
    let view = TradeView {
        category_id: category_id.to_owned(),
        category_page,
        item_id: item.id.clone(),
        mode,
        qty: initial.clamp(1, limit.max(1)),
    };
    let Some(built) = build_trade_menu(host, api, uuid, &view) else {
        menus::tell(host, uuid, red("Не удалось открыть окно сделки."));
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
            state().menus.insert((uuid, window), ShopView::Trade(view));
            true
        }
        None => {
            menus::tell(host, uuid, red("Не удалось открыть окно сделки."));
            false
        }
    }
}

fn refresh_trade(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    uuid: u128,
    window: i32,
    view: &TradeView,
) {
    let Some(built) = build_trade_menu(host, api, uuid, view) else {
        return;
    };
    if menus::refresh_items(host, uuid, window, built.items) {
        state()
            .menus
            .insert((uuid, window), ShopView::Trade(view.clone()));
    }
}

// --- limits and helpers --------------------------------------------------------------------

fn max_affordable(balance_cents: i64, unit_cents: i64, tax_percent: f64) -> u32 {
    if unit_cents <= 0 || balance_cents < unit_cents {
        return 0;
    }
    let mut low = 0i64;
    let mut high = (balance_cents / unit_cents).max(0);
    while low < high {
        let mid = (low + high + 1) / 2;
        let base = unit_cents.saturating_mul(mid);
        let tax = tax_amount(base, tax_percent);
        if base.saturating_add(tax) <= balance_cents {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    low.clamp(0, i64::from(u32::MAX)) as u32
}

fn buy_limit(host: &mut dyn ServerHost, api: &OverloadAPI, uuid: u128, item: &ShopItem) -> u32 {
    let Some(unit) = item.buy_cents else {
        return 0;
    };
    let tax = state().config.tax_percent;
    let Some(template) = menus::item_stack(host, &item.id, 1) else {
        return 0;
    };
    let Some(player) = host.player(uuid) else {
        return 0;
    };
    let slots = menus::main_inventory(host, player);
    let stack_limit = menus::stack_limit(host, &template);
    let fit = menus::fit_capacity(host, &slots, &template);
    let affordable = max_affordable(api.get_balance_unchecked(uuid), unit, tax);
    stack_limit.min(fit).min(affordable).max(0)
}

fn sell_limit(host: &mut dyn ServerHost, uuid: u128, item: &ShopItem) -> u32 {
    if item.sell_cents.is_none() {
        return 0;
    }
    let Some(template) = menus::item_stack(host, &item.id, 1) else {
        return 0;
    };
    let Some(player) = host.player(uuid) else {
        return 0;
    };
    let slots = menus::main_inventory(host, player);
    menus::count_matching(&slots, &template)
}

fn clamp_qty(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    uuid: u128,
    item: &ShopItem,
    mode: TradeMode,
    qty: u32,
) -> u32 {
    let limit = match mode {
        TradeMode::Buy => buy_limit(host, api, uuid, item),
        TradeMode::Sell => sell_limit(host, uuid, item),
    };
    qty.clamp(1, limit.max(1))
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
    match view {
        ShopView::Root { targets } => {
            if !api.has_permission(uuid, PERM_SHOP_USE) {
                menus::tell(
                    host,
                    uuid,
                    red(format!("Недостаточно прав: нужно право {PERM_SHOP_USE}.")),
                );
                return;
            }
            let Some((_, category_id)) = targets
                .iter()
                .find(|(target_slot, _)| *target_slot == slot)
                .cloned()
            else {
                return;
            };
            open_category(host, api, uuid, &category_id, 0);
        }
        ShopView::Category {
            category_id,
            page,
            targets,
        } => {
            if !api.has_permission(uuid, PERM_SHOP_USE) {
                menus::tell(
                    host,
                    uuid,
                    red(format!("Недостаточно прав: нужно право {PERM_SHOP_USE}.")),
                );
                return;
            }
            if slot == CAT_PREV {
                if page > 0 {
                    open_category(host, api, uuid, &category_id, page - 1);
                }
                return;
            }
            if slot == CAT_BACK {
                open_categories(host, api, uuid);
                return;
            }
            if slot == CAT_NEXT {
                open_category(host, api, uuid, &category_id, page + 1);
                return;
            }
            let Some((_, item_id)) = targets
                .iter()
                .find(|(target_slot, _)| *target_slot == slot)
                .cloned()
            else {
                return;
            };
            let trade_mode = if is_right {
                TradeMode::Sell
            } else {
                TradeMode::Buy
            };
            open_trade(host, api, uuid, &category_id, page, &item_id, trade_mode);
        }
        ShopView::Trade(trade) => {
            if !is_left {
                return;
            }
            handle_trade_click(host, api, uuid, window, trade, slot);
        }
    }
}

fn handle_trade_click(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    uuid: u128,
    window: i32,
    mut view: TradeView,
    slot: usize,
) {
    let Some(item) = find_item(&state().catalog, &view.item_id) else {
        open_categories(host, api, uuid);
        return;
    };
    let limit = |host: &mut dyn ServerHost, api: &OverloadAPI, view: &TradeView| match view.mode {
        TradeMode::Buy => buy_limit(host, api, uuid, &item),
        TradeMode::Sell => sell_limit(host, uuid, &item),
    };
    match slot {
        TRADE_MINUS_64 | TRADE_MINUS_16 | TRADE_MINUS_1 => {
            let delta = match slot {
                TRADE_MINUS_64 => -64i64,
                TRADE_MINUS_16 => -16,
                _ => -1,
            };
            let max = i64::from(limit(host, api, &view).max(1));
            view.qty = (i64::from(view.qty) + delta).clamp(1, max) as u32;
            refresh_trade(host, api, uuid, window, &view);
        }
        TRADE_PLUS_1 | TRADE_PLUS_16 | TRADE_PLUS_64 => {
            let delta = match slot {
                TRADE_PLUS_64 => 64i64,
                TRADE_PLUS_16 => 16,
                _ => 1,
            };
            let max = i64::from(limit(host, api, &view).max(1));
            view.qty = (i64::from(view.qty) + delta).clamp(1, max) as u32;
            refresh_trade(host, api, uuid, window, &view);
        }
        TRADE_QUICK => {
            view.qty = limit(host, api, &view).max(1);
            refresh_trade(host, api, uuid, window, &view);
        }
        TRADE_TOGGLE => {
            let other = view.mode.other();
            let available = match other {
                TradeMode::Buy => item.buy_cents.is_some(),
                TradeMode::Sell => item.sell_cents.is_some(),
            };
            if !available {
                menus::tell(
                    host,
                    uuid,
                    red(match other {
                        TradeMode::Buy => "Покупка этого товара отключена.",
                        TradeMode::Sell => "Продажа этого товара отключена.",
                    }),
                );
                return;
            }
            view.mode = other;
            view.qty = clamp_qty(host, api, uuid, &item, view.mode, view.qty);
            refresh_trade(host, api, uuid, window, &view);
        }
        TRADE_BACK => {
            open_category(host, api, uuid, &view.category_id, view.category_page);
        }
        TRADE_CONFIRM => {
            let message = execute_trade(host, api, uuid, &item, view.mode, view.qty);
            menus::tell(host, uuid, message);
            view.qty = clamp_qty(host, api, uuid, &item, view.mode, view.qty);
            refresh_trade(host, api, uuid, window, &view);
        }
        _ => {}
    }
}

// --- transactions --------------------------------------------------------------------------

fn execute_trade(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    uuid: u128,
    item: &ShopItem,
    mode: TradeMode,
    qty: u32,
) -> Text {
    match mode {
        TradeMode::Buy => buy_item(host, api, uuid, item, qty),
        TradeMode::Sell => sell_item(host, api, uuid, item, qty),
    }
}

fn buy_item(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    uuid: u128,
    item: &ShopItem,
    qty: u32,
) -> Text {
    let Some(unit_cents) = item.buy_cents else {
        return red("Покупка этого товара отключена.");
    };
    let quantity = qty.max(1);
    let tax_percent = state().config.tax_percent;
    let Some(base_cents) = unit_cents.checked_mul(i64::from(quantity)) else {
        return red("Слишком большая сумма.");
    };
    let tax_cents = tax_amount(base_cents, tax_percent);
    let Some(total_cents) = base_cents.checked_add(tax_cents) else {
        return red("Слишком большая сумма.");
    };
    let Some(template) = menus::item_stack(host, &item.id, 1) else {
        return red("Товар недоступен в этом мире.");
    };
    let display_name = category_item_name(host, item);
    let balance = api.get_balance_unchecked(uuid);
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
    let reason = if tax_cents > 0 {
        format!("shop buy {} x{} (tax {})", item.id, quantity, tax_cents)
    } else {
        format!("shop buy {} x{}", item.id, quantity)
    };
    let outcome: Result<i64, String> = host.transaction(|host, _tx| {
        let Some(player) = host.player(uuid) else {
            return Err("Игрок не в сети.".to_owned());
        };
        menus::apply_updates(host, player, &planned)
            .map_err(|_| "Не удалось изменить инвентарь.".to_owned())?;
        api.withdraw_with_actor(&shop_actor(), &Target::player(uuid), total_cents, &reason)
            .map_err(economy_message)
    });
    match outcome {
        Ok(new_balance) => {
            if tax_cents > 0 {
                green(format!(
                    "Куплено: {display_name} x{quantity} за {} (налог {}). Баланс: {}.",
                    api.format_balance(total_cents),
                    api.format_balance(tax_cents),
                    api.format_balance(new_balance)
                ))
            } else {
                green(format!(
                    "Куплено: {display_name} x{quantity} за {}. Баланс: {}.",
                    api.format_balance(total_cents),
                    api.format_balance(new_balance)
                ))
            }
        }
        Err(error) => red(error),
    }
}

fn sell_item(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    uuid: u128,
    item: &ShopItem,
    qty: u32,
) -> Text {
    let Some(unit_cents) = item.sell_cents else {
        return red("Продажа этого товара отключена.");
    };
    let quantity = qty.max(1);
    let tax_percent = state().config.tax_percent;
    let Some(base_cents) = unit_cents.checked_mul(i64::from(quantity)) else {
        return red("Слишком большая сумма.");
    };
    let tax_cents = tax_amount(base_cents, tax_percent);
    let total_cents = base_cents.saturating_sub(tax_cents);
    if total_cents <= 0 {
        return red("Налог магазина не оставляет выручки от продажи.");
    }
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
    let reason = if tax_cents > 0 {
        format!("shop sell {} x{} (tax {})", item.id, quantity, tax_cents)
    } else {
        format!("shop sell {} x{}", item.id, quantity)
    };
    let outcome: Result<i64, String> = host.transaction(|host, _tx| {
        let Some(player) = host.player(uuid) else {
            return Err("Игрок не в сети.".to_owned());
        };
        menus::apply_updates(host, player, &planned)
            .map_err(|_| "Не удалось изменить инвентарь.".to_owned())?;
        api.deposit_with_actor(&shop_actor(), &Target::player(uuid), total_cents, &reason)
            .map_err(economy_message)
    });
    match outcome {
        Ok(new_balance) => {
            if tax_cents > 0 {
                green(format!(
                    "Продано: {display_name} x{quantity} за {} (налог {}). Баланс: {}.",
                    api.format_balance(total_cents),
                    api.format_balance(tax_cents),
                    api.format_balance(new_balance)
                ))
            } else {
                green(format!(
                    "Продано: {display_name} x{quantity} за {}. Баланс: {}.",
                    api.format_balance(total_cents),
                    api.format_balance(new_balance)
                ))
            }
        }
        Err(error) => red(error),
    }
}
