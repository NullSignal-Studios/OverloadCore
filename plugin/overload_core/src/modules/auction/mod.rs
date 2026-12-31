//! Player auction house (`/ah`): active lot GUI with pagination, "Мои лоты", atomic
//! `BEGIN IMMEDIATE` purchases with tax, eco_transactions records, and expiry reclamation.

use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex, MutexGuard},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use mod_api::{
    Command, CommandArgumentValue, CommandInvocation, CommandSource, Flow, HostTransaction,
    ItemStack, RegisterCommandsEvent, RunModCommandEvent, ServerHost, Text,
};

use crate::{
    api::{
        AuctionError, AuctionListing, AuctionPurchase, OverloadAPI,
        text::{colored, plain, rich},
    },
    core::{
        config::{AuctionConfig, OverloadConfig},
        module::OverloadModule,
    },
    modules::{
        economy,
        menus::{self, MenuOwner},
    },
};

pub const PERM_AUCTION_USE: &str = "overload.auction.use";
pub const PERM_AUCTION_SELL: &str = "overload.auction.sell";

const MENU_ROWS: u8 = 6;
const PAGE_SIZE: usize = 45;
const EXPIRE_INTERVAL_SECS: u64 = 5;

#[derive(Clone, Debug)]
struct AuctionView {
    mine: bool,
    page: usize,
    ids: Vec<i64>,
}

struct AuctionState {
    config: AuctionConfig,
    menus: HashMap<(u128, i32), AuctionView>,
    next_tick: Instant,
}

impl Default for AuctionState {
    fn default() -> Self {
        Self {
            config: AuctionConfig::default(),
            menus: HashMap::new(),
            next_tick: Instant::now(),
        }
    }
}

static STATE: LazyLock<Mutex<AuctionState>> = LazyLock::new(|| Mutex::new(AuctionState::default()));

fn state() -> MutexGuard<'static, AuctionState> {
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

fn now_ts() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as i64)
}

fn min_price_cents(config: &AuctionConfig) -> i64 {
    (config.min_price * 100.0).round().max(1.0) as i64
}

fn max_price_cents(config: &AuctionConfig) -> i64 {
    (config.max_price * 100.0).round().max(1.0) as i64
}

fn format_remaining(expires_at: i64, now: i64) -> String {
    let secs = (expires_at - now).max(0);
    if secs <= 0 {
        return "истёк".into();
    }
    let hours = secs / 3600;
    let minutes = (secs % 3600) / 60;
    if hours >= 24 {
        format!("{} д {} ч", hours / 24, hours % 24)
    } else if hours > 0 {
        format!("{hours} ч {minutes} мин")
    } else if minutes > 0 {
        format!("{minutes} мин")
    } else {
        format!("{secs} с")
    }
}

fn auction_error_text(error: AuctionError) -> String {
    match error {
        AuctionError::NotFound => "Лот не найден.".into(),
        AuctionError::NotActive => "Лот уже недоступен.".into(),
        AuctionError::Expired => "Срок лота истёк.".into(),
        AuctionError::OwnListing => "Нельзя купить собственный лот.".into(),
        AuctionError::InsufficientFunds => "Недостаточно средств.".into(),
        AuctionError::LimitReached => "Достигнут лимит активных лотов.".into(),
        AuctionError::Forbidden => "Это не ваш лот.".into(),
        AuctionError::AlreadyReturned => "Лот уже закрыт.".into(),
        AuctionError::Overflow => "Слишком большая сумма.".into(),
        AuctionError::Storage(message) => format!("Ошибка хранилища: {message}"),
    }
}

// --- module --------------------------------------------------------------------------------

pub struct AuctionModule;

pub static AUCTION: AuctionModule = AuctionModule;

fn validate_config(config: &AuctionConfig) -> Result<(), String> {
    if !config.tax_percent.is_finite() || !(0.0..=100.0).contains(&config.tax_percent) {
        return Err("auction.tax_percent должен быть в диапазоне 0..100".into());
    }
    if !config.min_price.is_finite() || config.min_price < 0.0 {
        return Err("auction.min_price не может быть отрицательной".into());
    }
    if !config.max_price.is_finite() || config.max_price <= 0.0 {
        return Err("auction.max_price должна быть больше нуля".into());
    }
    if config.max_price < config.min_price {
        return Err("auction.max_price меньше auction.min_price".into());
    }
    if min_price_cents(config) <= 0 {
        return Err("auction.min_price должна быть не меньше 0.01".into());
    }
    if config.listing_duration_hours == 0 {
        return Err("auction.listing_duration_hours должна быть больше нуля".into());
    }
    Ok(())
}

impl OverloadModule for AuctionModule {
    fn name(&self) -> &'static str {
        "auction"
    }

    fn dependencies(&self) -> &'static [&'static str] {
        &["economy"]
    }

    fn on_enable(&self, _api: &OverloadAPI, config: &OverloadConfig) -> Result<(), String> {
        match validate_config(&config.auction) {
            Ok(()) => {
                let mut state = state();
                state.config = config.auction.clone();
                state.next_tick = Instant::now();
                if !state.config.enabled {
                    state.menus.clear();
                }
                Ok(())
            }
            Err(error) => {
                state().config.enabled = false;
                Err(error)
            }
        }
    }

    fn on_disable(&self, _api: &OverloadAPI) {
        state().menus.clear();
    }

    fn on_tick(
        &self,
        host: &mut dyn ServerHost,
        api: &OverloadAPI,
        _config: &OverloadConfig,
    ) {
        if !state().config.enabled {
            return;
        }
        {
            let mut state = state();
            let now = Instant::now();
            if now < state.next_tick {
                return;
            }
            state.next_tick = now + Duration::from_secs(EXPIRE_INTERVAL_SECS);
        }
        let now = now_ts();
        let _ = api.auction_expire(now);
        for session in api.sessions().all() {
            if !session.authenticated {
                continue;
            }
            let pending = api.auction_pending_sales(session.uuid);
            if pending.is_empty() {
                continue;
            }
            let Some(player) = host.player(session.uuid) else {
                continue;
            };
            let mut notified = Vec::new();
            for listing in pending {
                let line = sale_message(host, api, &listing);
                if player.tell(host, line).is_ok() {
                    notified.push(listing.id);
                }
            }
            if !notified.is_empty() {
                api.auction_mark_seller_notified(&notified);
            }
        }
    }
}

pub fn register_commands(event: &mut RegisterCommandsEvent<'_>) {
    event.commands.push(Command::new("ah"));
    event.commands.push(Command::new("ah sell <price:word>"));
    event.commands.push(Command::new("ah cancel <id:integer>"));
}

fn player_uuid(source: &CommandSource) -> Option<u128> {
    match source {
        CommandSource::Player { player, .. } => Some(player.uuid()),
        _ => None,
    }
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

fn integer_arg(invocation: &CommandInvocation, name: &str) -> Option<i64> {
    invocation
        .arguments
        .iter()
        .find(|argument| argument.name == name)
        .and_then(|argument| match &argument.value {
            CommandArgumentValue::Integer(value) => Some(i64::from(*value)),
            CommandArgumentValue::Long(value) => Some(*value),
            CommandArgumentValue::String(value) => value.trim().parse::<i64>().ok(),
            _ => None,
        })
}

pub fn run_mod_command(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    event: &mut RunModCommandEvent<'_>,
) -> Flow {
    let Some(root) = event.command.literals.first() else {
        return Flow::Continue;
    };
    if !root.eq_ignore_ascii_case("ah") {
        return Flow::Continue;
    }
    let subcommand = event
        .command
        .literals
        .get(1)
        .map(|literal| literal.to_ascii_lowercase());
    let lines = match subcommand.as_deref() {
        None => match player_uuid(event.source) {
            Some(uuid) => cmd_open(host, api, uuid),
            None => vec![red("Команда доступна только игроку.")],
        },
        Some("sell") => cmd_sell(host, api, event.source, event.command),
        Some("cancel") => cmd_cancel(host, api, event.source, event.command),
        Some(_) => vec![plain(
            "Использование: /ah, /ah sell <price>, /ah cancel <id>",
        )],
    };
    for line in lines {
        let _ = host.commands().feedback(line);
    }
    Flow::Cancel
}

fn cmd_open(host: &mut dyn ServerHost, api: &OverloadAPI, uuid: u128) -> Vec<Text> {
    if !state().config.enabled {
        return vec![yellow("Аукцион отключён в конфигурации.")];
    }
    if !api.has_permission(uuid, PERM_AUCTION_USE) {
        return vec![red(format!(
            "Недостаточно прав: нужно право {PERM_AUCTION_USE}."
        ))];
    }
    if open_main(host, api, uuid, 0) {
        Vec::new()
    } else {
        vec![red("Не удалось открыть аукцион.")]
    }
}

fn cmd_sell(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    source: &CommandSource,
    invocation: &CommandInvocation,
) -> Vec<Text> {
    let Some(uuid) = player_uuid(source) else {
        return vec![red("Команда доступна только игроку.")];
    };
    let config = state().config.clone();
    if !config.enabled {
        return vec![yellow("Аукцион отключён в конфигурации.")];
    }
    if !api.has_permission(uuid, PERM_AUCTION_SELL) {
        return vec![red(format!(
            "Недостаточно прав: нужно право {PERM_AUCTION_SELL}."
        ))];
    }
    let Some(price_raw) = word_arg(invocation, "price") else {
        return vec![plain("Использование: /ah sell <price>")];
    };
    let cents = match economy::parse_cents(price_raw, false) {
        Ok(cents) => cents,
        Err(error) => return vec![red(error)],
    };
    let min_cents = min_price_cents(&config);
    let max_cents = max_price_cents(&config);
    if cents < min_cents || cents > max_cents {
        return vec![red(format!(
            "Цена лота должна быть от {} до {}.",
            api.format_balance(min_cents),
            api.format_balance(max_cents)
        ))];
    }
    let Some(player) = host.player(uuid) else {
        return vec![red("Игрок не в сети.")];
    };
    let Some(selected) = player.selected_slot(host) else {
        return vec![red("Не удалось определить слот основной руки.")];
    };
    let hand = player
        .inventory_slots(host)
        .and_then(|slots| {
            slots
                .into_iter()
                .find(|(slot, _)| *slot == selected as u32)
                .map(|(_, stack)| stack)
        });
    let Some(stack) = hand else {
        return vec![red(
            "Возьмите предмет в основную руку, чтобы выставить его на аукцион.",
        )];
    };
    let item_id = stack.item().id(host);
    let item_count = stack.count();
    let display_name = menus::item_name(host, &stack);
    let item_data = match host.item_to_json(Some(&stack)) {
        Ok(json) => json,
        Err(_) => return vec![red("Не удалось сохранить предмет для лота.")],
    };
    let Some(seller_name) = api.sessions().get(uuid).map(|session| session.name) else {
        return vec![red("Игрок не в сети.")];
    };
    let duration_secs = config.listing_duration_hours.saturating_mul(3600);
    let max_listings = config.max_listings_per_player;
    let outcome: Result<AuctionListing, String> = host.transaction(|host, _tx| {
        let Some(player) = host.player(uuid) else {
            return Err("Игрок не в сети.".to_owned());
        };
        player
            .set_inventory_slot(host, selected as u32, None)
            .map_err(|_| "Не удалось взять предмет из руки.".to_owned())?;
        api.auction_create(
            uuid,
            &seller_name,
            &item_id,
            item_count,
            Some(&item_data),
            cents,
            duration_secs,
            max_listings,
        )
        .map_err(auction_error_text)
    });
    match outcome {
        Ok(listing) => vec![green(format!(
            "Лот #{} выставлен: {display_name} x{item_count} за {}. Комиссия {}%, срок {} ч.",
            listing.id,
            api.format_balance(listing.price_cents),
            trim_percent(config.tax_percent),
            config.listing_duration_hours
        ))],
        Err(error) => vec![red(error)],
    }
}

fn trim_percent(value: f64) -> String {
    if (value - value.round()).abs() < 0.001 {
        format!("{}", value.round() as i64)
    } else {
        format!("{value:.2}")
    }
}

fn cmd_cancel(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    source: &CommandSource,
    invocation: &CommandInvocation,
) -> Vec<Text> {
    let Some(uuid) = player_uuid(source) else {
        return vec![red("Команда доступна только игроку.")];
    };
    if !state().config.enabled {
        return vec![yellow("Аукцион отключён в конфигурации.")];
    }
    if !api.has_permission(uuid, PERM_AUCTION_USE)
        && !api.has_permission(uuid, PERM_AUCTION_SELL)
    {
        return vec![red(format!(
            "Недостаточно прав: нужно право {PERM_AUCTION_USE}."
        ))];
    }
    let Some(listing_id) = integer_arg(invocation, "id") else {
        return vec![plain("Использование: /ah cancel <id>")];
    };
    vec![cancel_or_claim(host, api, uuid, listing_id)]
}

// --- item helpers --------------------------------------------------------------------------

fn listing_stack(host: &dyn ServerHost, listing: &AuctionListing) -> Option<ItemStack> {
    if let Some(data) = listing.item_data.as_deref() {
        if let Ok(Some(stack)) = host.item_from_json(data) {
            return Some(stack);
        }
    }
    let id = serde_json::to_string(&listing.item_id).ok()?;
    let json = format!(
        r#"{{"id":{id},"count":{}}}"#,
        listing.item_count.clamp(1, 99)
    );
    host.item_from_json(&json).ok().flatten()
}

fn listing_display_name(host: &dyn ServerHost, listing: &AuctionListing) -> String {
    listing_stack(host, listing)
        .map(|stack| menus::item_name(host, &stack))
        .unwrap_or_else(|| menus::pretty_item_name(&listing.item_id))
}

fn sale_message(host: &dyn ServerHost, api: &OverloadAPI, listing: &AuctionListing) -> Text {
    let name = listing_display_name(host, listing);
    rich(&format!(
        "&#6B7280[Аукцион] &fВаш лот &#FBBF24#{} &fпродан: &#E5E7EB{name} x{} &fза &#FBBF24{}. &7На баланс зачислено &#A7F3D0{} &8(комиссия {})",
        listing.id,
        listing.item_count,
        api.format_balance(listing.price_cents),
        api.format_balance(listing.net_cents),
        api.format_balance(listing.tax_cents)
    ))
}

// --- menu building -------------------------------------------------------------------------

struct PageData {
    items: Vec<Option<ItemStack>>,
    ids: Vec<i64>,
    page: usize,
}

fn listing_icon(
    host: &dyn ServerHost,
    api: &OverloadAPI,
    listing: &AuctionListing,
    viewer: u128,
    mine_view: bool,
    now: i64,
) -> Option<ItemStack> {
    let clean = listing_stack(host, listing)?;
    let mut icon = clean.clone();
    let name = format!(
        "&#E5E7EB{} &#9CA3AFx{}",
        menus::item_name(host, &clean),
        clean.count()
    );
    let price = api.format_balance(listing.price_cents);
    let mut lore_sources = vec![
        format!("&7Цена: &#FBBF24{price}"),
        format!("&7Продавец: &#E5E7EB{}", listing.seller_name),
        format!("&7Лот: &#E5E7EB#{}", listing.id),
    ];
    if listing.status == "expired" {
        lore_sources.push("&cСрок истёк".to_owned());
        lore_sources.push(" ".to_owned());
        lore_sources.push("&aЛКМ — забрать предмет".to_owned());
    } else {
        lore_sources.push(format!(
            "&7Осталось: &#E5E7EB{}",
            format_remaining(listing.expires_at, now)
        ));
        lore_sources.push(" ".to_owned());
        if mine_view {
            lore_sources.push("&cЛКМ — снять лот".to_owned());
        } else if listing.seller_uuid == viewer {
            lore_sources.push("&cПКМ — снять лот".to_owned());
            lore_sources.push("&8Ваш лот".to_owned());
        } else {
            lore_sources.push("&8ЛКМ — купить".to_owned());
        }
    }
    let name_text = menus::item_text(&name);
    let lore: Vec<Text> = lore_sources
        .iter()
        .map(|line| menus::item_text(line))
        .collect();
    icon.set_display(host, Some(&name_text), &lore).ok()?;
    Some(icon)
}

fn build_page(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    uuid: u128,
    mine: bool,
    requested_page: usize,
    now: i64,
) -> PageData {
    let rows = usize::from(MENU_ROWS);
    let nav = (rows - 1) * 9;
    let mut items: Vec<Option<ItemStack>> = vec![None; rows * 9];
    let mut ids = Vec::new();
    let total_pages;
    let page;
    if mine {
        let all = api.auction_listings_by_seller(uuid, now);
        total_pages = all.len().max(1).div_ceil(PAGE_SIZE);
        page = requested_page.min(total_pages.saturating_sub(1));
        for (index, listing) in all
            .iter()
            .skip(page * PAGE_SIZE)
            .take(PAGE_SIZE)
            .enumerate()
        {
            if let Some(icon) = listing_icon(host, api, listing, uuid, true, now) {
                items[index] = Some(icon);
            }
            ids.push(listing.id);
        }
    } else {
        let total = api.auction_count_active(now);
        total_pages = total.max(1).div_ceil(PAGE_SIZE);
        page = requested_page.min(total_pages.saturating_sub(1));
        for (index, listing) in api
            .auction_list_active(now, PAGE_SIZE as u32, (page * PAGE_SIZE) as u32)
            .iter()
            .enumerate()
        {
            if let Some(icon) = listing_icon(host, api, listing, uuid, false, now) {
                items[index] = Some(icon);
            }
            ids.push(listing.id);
        }
    }
    if page > 0 {
        items[nav] = menus::icon(
            host,
            "minecraft:arrow",
            "&#E5E7EB‹ Назад",
            &["&8Предыдущая страница"],
        );
    }
    if mine {
        items[nav + 4] = menus::icon(
            host,
            "minecraft:arrow",
            "&#FFB300К аукциону",
            &["&7Вернуться к активным лотам"],
        );
    } else {
        let my_count = api
            .auction_listings_by_seller(uuid, now)
            .iter()
            .filter(|listing| listing.status == "active")
            .count();
        let max_listings = state().config.max_listings_per_player;
        let limit_line = if max_listings == 0 {
            "&7Лимит: &fбез ограничений".to_owned()
        } else {
            format!("&7Ваши лоты: &f{my_count}&8/{max_listings}")
        };
        items[nav + 4] = menus::icon(
            host,
            "minecraft:chest",
            "&#FFB300Мои лоты",
            &[
                "&7Снять лот или забрать истёкший",
                limit_line.as_str(),
                " ",
                "&8Нажмите, чтобы открыть",
            ],
        );
    }
    if page + 1 < total_pages {
        items[nav + 8] = menus::icon(
            host,
            "minecraft:arrow",
            "&#E5E7EBВперёд ›",
            &["&8Следующая страница"],
        );
    }
    PageData { items, ids, page }
}

/// Opens the main auction menu (`/ah`).
pub fn open_main(host: &mut dyn ServerHost, api: &OverloadAPI, uuid: u128, page: usize) -> bool {
    if !state().config.enabled {
        menus::tell(host, uuid, yellow("Аукцион отключён в конфигурации."));
        return false;
    }
    if !api.has_permission(uuid, PERM_AUCTION_USE) {
        menus::tell(
            host,
            uuid,
            red(format!(
                "Недостаточно прав: нужно право {PERM_AUCTION_USE}."
            )),
        );
        return false;
    }
    let now = now_ts();
    let _ = api.auction_expire(now);
    let built = build_page(host, api, uuid, false, page, now);
    match menus::open_menu(
        host,
        uuid,
        MenuOwner::Auction,
        MENU_ROWS,
        menus::title("АУКЦИОН"),
        built.items,
    ) {
        Some(window) => {
            state().menus.insert(
                (uuid, window),
                AuctionView {
                    mine: false,
                    page: built.page,
                    ids: built.ids,
                },
            );
            true
        }
        None => {
            menus::tell(host, uuid, red("Не удалось открыть аукцион."));
            false
        }
    }
}

fn open_mine(host: &mut dyn ServerHost, api: &OverloadAPI, uuid: u128, page: usize) -> bool {
    if !state().config.enabled {
        menus::tell(host, uuid, yellow("Аукцион отключён в конфигурации."));
        return false;
    }
    if !api.has_permission(uuid, PERM_AUCTION_USE) {
        menus::tell(
            host,
            uuid,
            red(format!(
                "Недостаточно прав: нужно право {PERM_AUCTION_USE}."
            )),
        );
        return false;
    }
    let now = now_ts();
    let _ = api.auction_expire(now);
    let built = build_page(host, api, uuid, true, page, now);
    match menus::open_menu(
        host,
        uuid,
        MenuOwner::Auction,
        MENU_ROWS,
        menus::title("МОИ ЛОТЫ"),
        built.items,
    ) {
        Some(window) => {
            state().menus.insert(
                (uuid, window),
                AuctionView {
                    mine: true,
                    page: built.page,
                    ids: built.ids,
                },
            );
            true
        }
        None => {
            menus::tell(host, uuid, red("Не удалось открыть список лотов."));
            false
        }
    }
}

fn refresh_view(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    uuid: u128,
    window: i32,
    mine: bool,
    page: usize,
) {
    let now = now_ts();
    let _ = api.auction_expire(now);
    let built = build_page(host, api, uuid, mine, page, now);
    if menus::refresh_items(host, uuid, window, built.items) {
        if let Some(view) = state().menus.get_mut(&(uuid, window)) {
            view.mine = mine;
            view.page = built.page;
            view.ids = built.ids;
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
    let rows = usize::from(MENU_ROWS);
    if slot >= rows * 9 {
        return;
    }
    let nav = (rows - 1) * 9;
    if slot >= nav {
        if slot == nav {
            if view.page > 0 {
                refresh_view(host, api, uuid, window, view.mine, view.page - 1);
            }
        } else if slot == nav + 4 {
            if view.mine {
                open_main(host, api, uuid, 0);
            } else {
                open_mine(host, api, uuid, 0);
            }
        } else if slot == nav + 8 {
            refresh_view(host, api, uuid, window, view.mine, view.page + 1);
        }
        return;
    }
    if slot >= view.ids.len() {
        return;
    }
    let listing_id = view.ids[slot];
    let Some(mut listing) = api.auction_listing(listing_id) else {
        menus::tell(host, uuid, red("Лот не найден."));
        refresh_view(host, api, uuid, window, view.mine, view.page);
        return;
    };
    if view.mine {
        if listing.seller_uuid != uuid {
            menus::tell(host, uuid, red("Это не ваш лот."));
        } else {
            let message = cancel_or_claim(host, api, uuid, listing_id);
            menus::tell(host, uuid, message);
        }
        refresh_view(host, api, uuid, window, view.mine, view.page);
        return;
    }
    if !api.has_permission(uuid, PERM_AUCTION_USE) {
        menus::tell(
            host,
            uuid,
            red(format!(
                "Недостаточно прав: нужно право {PERM_AUCTION_USE}."
            )),
        );
        return;
    }
    let now = now_ts();
    if listing.status == "active" && listing.expires_at <= now {
        let _ = api.auction_expire(now);
        if let Some(refreshed) = api.auction_listing(listing_id) {
            listing = refreshed;
        }
    }
    match listing.status.as_str() {
        "active" => {
            if listing.seller_uuid == uuid {
                if is_right {
                    let message = cancel_or_claim(host, api, uuid, listing_id);
                    menus::tell(host, uuid, message);
                } else {
                    menus::tell(
                        host,
                        uuid,
                        yellow(
                            "Это ваш лот. Снимите его через «Мои лоты» или /ah cancel <id>.",
                        ),
                    );
                }
            } else if is_left {
                let message = buy_listing(host, api, uuid, &listing);
                menus::tell(host, uuid, message);
            } else {
                menus::tell(host, uuid, yellow("ЛКМ — купить лот."));
            }
        }
        "expired" => {
            if listing.seller_uuid == uuid {
                let message = cancel_or_claim(host, api, uuid, listing_id);
                menus::tell(host, uuid, message);
            } else {
                menus::tell(host, uuid, red("Срок лота истёк."));
            }
        }
        _ => {
            menus::tell(host, uuid, red("Лот уже недоступен."));
        }
    }
    refresh_view(host, api, uuid, window, view.mine, view.page);
}

// --- transactions --------------------------------------------------------------------------

fn buy_listing(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    buyer: u128,
    listing: &AuctionListing,
) -> Text {
    let config = state().config.clone();
    if !config.enabled {
        return red("Аукцион отключён в конфигурации.");
    }
    if listing.status != "active" {
        return red(if listing.status == "expired" {
            "Срок лота истёк."
        } else {
            "Лот уже недоступен."
        });
    }
    let now = now_ts();
    if listing.expires_at <= now {
        let _ = api.auction_expire(now);
        return red("Срок лота истёк.");
    }
    if listing.seller_uuid == buyer {
        return red("Нельзя купить собственный лот.");
    }
    let price = listing.price_cents;
    let balance = api.get_balance(buyer);
    if balance < price {
        return red(format!(
            "Недостаточно средств: нужно {}, у вас {}.",
            api.format_balance(price),
            api.format_balance(balance)
        ));
    }
    let Some(stack) = listing_stack(host, listing) else {
        return red("Предмет лота недоступен в этом мире.");
    };
    let display_name = menus::item_name(host, &stack);
    let count = stack.count();
    let Some(buyer_name) = api.sessions().get(buyer).map(|session| session.name) else {
        return red("Игрок не в сети.");
    };
    let Some(player) = host.player(buyer) else {
        return red("Игрок не в сети.");
    };
    let slots = menus::main_inventory(host, player);
    if !menus::can_fit(host, &slots, &stack) {
        return red("Недостаточно места в инвентаре.");
    }
    let tax_percent = config.tax_percent;
    let outcome: Result<AuctionPurchase, String> = host.transaction(|host, _tx| {
        let Some(player) = host.player(buyer) else {
            return Err("Игрок не в сети.".to_owned());
        };
        let slots = menus::main_inventory(host, player);
        let max_stack = menus::stack_limit(host, &stack);
        let Some(planned) = menus::add_updates(&slots, &stack, max_stack) else {
            return Err("Недостаточно места в инвентаре.".to_owned());
        };
        menus::apply_updates(host, player, &planned)
            .map_err(|_| "Не удалось изменить инвентарь.".to_owned())?;
        api.auction_buy(listing.id, buyer, &buyer_name, tax_percent)
            .map_err(auction_error_text)
    });
    match outcome {
        Ok(purchase) => {
            let seller_uuid = purchase.listing.seller_uuid;
            if api.is_authenticated(seller_uuid) {
                if let Some(seller) = host.player(seller_uuid) {
                    let line = sale_message(host, api, &purchase.listing);
                    if seller.tell(host, line).is_ok() {
                        api.auction_mark_seller_notified(&[purchase.listing.id]);
                    }
                }
            }
            green(format!(
                "Куплено: {display_name} x{count} за {}. Баланс: {}.",
                api.format_balance(price),
                api.format_balance(api.get_balance(buyer))
            ))
        }
        Err(error) => red(error),
    }
}

fn cancel_or_claim(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    seller: u128,
    listing_id: i64,
) -> Text {
    let Some(listing) = api.auction_listing(listing_id) else {
        return red("Лот не найден.");
    };
    if listing.seller_uuid != seller {
        return red("Это не ваш лот.");
    }
    if listing.status == "sold" {
        return red("Лот уже продан.");
    }
    if listing.returned {
        return red("Лот уже закрыт.");
    }
    let now = now_ts();
    if listing.status == "active" && listing.expires_at <= now {
        let _ = api.auction_expire(now);
    }
    let Some(listing) = api.auction_listing(listing_id) else {
        return red("Лот не найден.");
    };
    if listing.returned || !(listing.status == "active" || listing.status == "expired") {
        return red("Лот уже закрыт.");
    }
    let Some(stack) = listing_stack(host, &listing) else {
        return red("Предмет лота недоступен в этом мире.");
    };
    let display_name = menus::item_name(host, &stack);
    let count = stack.count();
    let Some(player) = host.player(seller) else {
        return red("Игрок не в сети.");
    };
    let slots = menus::main_inventory(host, player);
    if !menus::can_fit(host, &slots, &stack) {
        return red("Недостаточно места в инвентаре для возврата предмета.");
    }
    let outcome: Result<AuctionListing, String> = host.transaction(|host, _tx| {
        let Some(player) = host.player(seller) else {
            return Err("Игрок не в сети.".to_owned());
        };
        let slots = menus::main_inventory(host, player);
        let max_stack = menus::stack_limit(host, &stack);
        let Some(planned) = menus::add_updates(&slots, &stack, max_stack) else {
            return Err("Недостаточно места в инвентаре.".to_owned());
        };
        menus::apply_updates(host, player, &planned)
            .map_err(|_| "Не удалось изменить инвентарь.".to_owned())?;
        api.auction_release(listing_id, seller).map_err(auction_error_text)
    });
    match outcome {
        Ok(released) => {
            if released.status == "cancelled" {
                green(format!(
                    "Лот #{} снят, предмет возвращён: {display_name} x{count}.",
                    released.id
                ))
            } else {
                green(format!(
                    "Предмет из лота #{} возвращён: {display_name} x{count}.",
                    released.id
                ))
            }
        }
        Err(error) => red(error),
    }
}
