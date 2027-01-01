//! Vault-style economy: integer-cent accounts in SQLite, atomic operations and commands.
//!
//! All money is stored and moved as `i64` cents; command amounts like `12.50` are parsed to
//! exact cents without floating point arithmetic.

use std::{
    sync::{
        LazyLock, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use mod_api::{
    Command, CommandArgumentValue, CommandInvocation, CommandSource, Flow, RegisterCommandsEvent,
    RunModCommandEvent, ServerHost, Text,
};

use crate::{
    api::{
        EconomyError, OverloadAPI,
        text::{colored, plain},
    },
    core::{
        auth::{Actor, Target, actor_from_command_source, trusted_core_actor},
        config::{OverloadConfig, WealthTaxConfig},
        module::OverloadModule,
    },
};

pub const ECO_ADMIN_NODE: &str = "overload.economy.admin";

struct WealthState {
    config: WealthTaxConfig,
    /// `(min_balance_cents, percent)` sorted ascending by threshold.
    tiers: Vec<(i64, f64)>,
    next_run: Instant,
}

impl Default for WealthState {
    fn default() -> Self {
        Self {
            config: WealthTaxConfig::default(),
            tiers: Vec::new(),
            next_run: Instant::now(),
        }
    }
}

static WEALTH: LazyLock<Mutex<WealthState>> = LazyLock::new(|| Mutex::new(WealthState::default()));

fn wealth_state() -> MutexGuard<'static, WealthState> {
    WEALTH.lock().unwrap_or_else(|error| error.into_inner())
}

fn parse_wealth_tiers(config: &WealthTaxConfig) -> Result<Vec<(i64, f64)>, String> {
    let mut tiers = Vec::new();
    for (index, tier) in config.tiers.iter().enumerate() {
        if !tier.min_balance.is_finite() || tier.min_balance < 0.0 {
            return Err(format!(
                "economy.wealth_tax.tiers[{index}]: min_balance не может быть отрицательным"
            ));
        }
        if !tier.percent.is_finite() || !(0.0..=100.0).contains(&tier.percent) {
            return Err(format!(
                "economy.wealth_tax.tiers[{index}]: percent должен быть в диапазоне 0..100"
            ));
        }
        let cents = (tier.min_balance * 100.0).round();
        if cents > i64::MAX as f64 {
            return Err(format!(
                "economy.wealth_tax.tiers[{index}]: слишком большой min_balance"
            ));
        }
        if tier.percent <= 0.0 {
            continue;
        }
        tiers.push((cents as i64, tier.percent));
    }
    tiers.sort_by_key(|(min_cents, _)| *min_cents);
    Ok(tiers)
}

fn apply_wealth_config(config: &WealthTaxConfig) -> Result<(), String> {
    let tiers = parse_wealth_tiers(config)?;
    let mut state = wealth_state();
    state.config = config.clone();
    state.tiers = tiers;
    let interval = Duration::from_secs(config.interval_minutes.max(1).saturating_mul(60));
    state.next_run = Instant::now() + interval;
    Ok(())
}

fn run_wealth_tax(host: &mut dyn ServerHost, api: &OverloadAPI) {
    let (enabled, exempt_permission, tiers) = {
        let state = wealth_state();
        (
            state.config.enabled,
            state.config.exempt_permission.trim().to_owned(),
            state.tiers.clone(),
        )
    };
    if !enabled || tiers.is_empty() {
        return;
    }
    let balances = api.account_balances();
    let mut charged = 0usize;
    let mut total_cents = 0i64;
    let mut errors = Vec::new();
    for (uuid, balance) in balances {
        if balance <= 0 {
            continue;
        }
        if !exempt_permission.is_empty() && api.has_permission(uuid, &exempt_permission) {
            continue;
        }
        let Some((_min_cents, percent)) = tiers
            .iter()
            .rev()
            .find(|(min_cents, _)| balance > *min_cents)
        else {
            continue;
        };
        let tax = ((balance as f64) * percent / 100.0).round() as i64;
        let tax = tax.clamp(0, balance);
        if tax <= 0 {
            continue;
        }
        match api.withdraw_with_actor(
            &trusted_core_actor(),
            &Target::player(uuid),
            tax,
            "wealth_tax",
        ) {
            Ok(_) => {
                charged += 1;
                total_cents = total_cents.saturating_add(tax);
            }
            Err(error) => errors.push(format!("{uuid:032x}: {error}")),
        }
    }
    for error in errors {
        api.logger().warn(host, format!("wealth_tax: {error}"));
    }
    if charged > 0 {
        api.audit_core(
            "wealth_tax",
            None,
            &format!("accounts={charged} total_cents={total_cents}"),
        );
        api.logger().info(
            host,
            format!(
                "wealth_tax: списано {} с {} счетов",
                api.format_balance(total_cents),
                charged
            ),
        );
    }
}

pub struct EconomyModule;

pub static ECONOMY: EconomyModule = EconomyModule;

static ENABLED: AtomicBool = AtomicBool::new(true);

pub fn is_enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

impl OverloadModule for EconomyModule {
    fn name(&self) -> &'static str {
        "economy"
    }

    fn required_capabilities(&self) -> &'static [crate::core::module::Capability] {
        &[
            crate::core::module::Capability::CoreAuditWrite,
            crate::core::module::Capability::EconomyRead,
            crate::core::module::Capability::EconomyModify,
        ]
    }

    fn is_config_enabled(&self, config: &crate::core::config::OverloadConfig) -> bool {
        config.economy.enabled
    }

    fn on_enable(
        &self,
        api: &OverloadAPI,
        config: &crate::core::config::OverloadConfig,
    ) -> Result<(), String> {
        if !config.economy.enabled {
            ENABLED.store(false, Ordering::Relaxed);
            let mut wealth = wealth_state();
            wealth.config.enabled = false;
            wealth.next_run = Instant::now();
            return Ok(());
        }
        ENABLED.store(true, Ordering::Relaxed);
        api.configure_currency(
            &config.economy.currency_name,
            &config.economy.currency_symbol,
            &config.economy.symbol_position,
        );
        apply_wealth_config(&config.economy.wealth_tax)
    }

    fn on_disable(&self, _api: &OverloadAPI) {
        ENABLED.store(false, Ordering::Relaxed);
        wealth_state().next_run = Instant::now();
    }

    fn on_tick(
        &self,
        host: &mut dyn ServerHost,
        api: &OverloadAPI,
        _config: &crate::core::config::OverloadConfig,
    ) {
        if !is_enabled() {
            return;
        }
        let due = {
            let mut state = wealth_state();
            if !state.config.enabled {
                return;
            }
            let now = Instant::now();
            if now < state.next_run {
                return;
            }
            let interval =
                Duration::from_secs(state.config.interval_minutes.max(1).saturating_mul(60));
            state.next_run = now + interval;
            true
        };
        if due {
            run_wealth_tax(host, api);
        }
    }
}

pub fn register_commands(event: &mut RegisterCommandsEvent<'_>) {
    event
        .commands
        .push(Command::new("bal [player:word]").alias("balance"));
    event
        .commands
        .push(Command::new("pay <player:player> <amount:word>"));
    event
        .commands
        .push(Command::new("eco give <player:word> <amount:word>"));
    event
        .commands
        .push(Command::new("eco take <player:word> <amount:word>"));
    event
        .commands
        .push(Command::new("eco set <player:word> <amount:word>"));
    event.commands.push(Command::new("baltop"));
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

fn player_target_arg(
    host: &dyn ServerHost,
    api: &OverloadAPI,
    invocation: &CommandInvocation,
    name: &str,
) -> Option<(u128, String)> {
    let argument = invocation
        .arguments
        .iter()
        .find(|argument| argument.name == name)?;
    match &argument.value {
        CommandArgumentValue::Player(player) => {
            let uuid = player.uuid();
            let resolved = api
                .sessions()
                .get(uuid)
                .map(|session| session.name)
                .or_else(|| player.name(host))
                .unwrap_or_else(|| format!("{uuid:032x}"));
            Some((uuid, resolved))
        }
        CommandArgumentValue::String(value) => api.resolve_player(host, value),
        _ => None,
    }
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

/// Parses a decimal amount into integer cents without using floating point.
pub(crate) fn parse_cents(raw: &str, allow_zero: bool) -> Result<i64, String> {
    let text = raw.trim();
    if text.is_empty() {
        return Err("Укажите сумму.".into());
    }
    if text.starts_with('-') {
        return Err("Сумма не может быть отрицательной.".into());
    }
    let text = text.strip_prefix('+').unwrap_or(text);
    let (whole_part, frac_part) = match text.split_once('.') {
        Some((whole, frac)) => (whole, Some(frac)),
        None => (text, None),
    };
    if (whole_part.is_empty() && frac_part.is_none())
        || !whole_part.chars().all(|ch| ch.is_ascii_digit())
    {
        return Err("Некорректная сумма. Пример: 100 или 12.50".into());
    }
    let whole: i64 = if whole_part.is_empty() {
        0
    } else {
        whole_part
            .parse::<i64>()
            .map_err(|_| "Слишком большая сумма.".to_string())?
    };
    let frac: i64 = match frac_part {
        None => 0,
        Some(frac) => {
            if frac.is_empty() || frac.len() > 2 || !frac.chars().all(|ch| ch.is_ascii_digit()) {
                return Err("Сумма должна иметь не более 2 знаков после запятой.".into());
            }
            let mut digits = frac.to_owned();
            if digits.len() == 1 {
                digits.push('0');
            }
            digits
                .parse::<i64>()
                .map_err(|_| "Некорректная сумма.".to_string())?
        }
    };
    let cents = whole
        .checked_mul(100)
        .and_then(|value| value.checked_add(frac))
        .ok_or_else(|| "Слишком большая сумма.".to_string())?;
    if !allow_zero && cents == 0 {
        return Err("Сумма должна быть больше нуля.".into());
    }
    Ok(cents)
}

fn economy_error(error: EconomyError) -> String {
    match error {
        EconomyError::Forbidden => "Недостаточно прав.".into(),
        EconomyError::InvalidAmount => "Сумма должна быть больше нуля.".into(),
        EconomyError::SameAccount => "Нельзя переводить деньги самому себе.".into(),
        EconomyError::InsufficientFunds => "Недостаточно средств.".into(),
        EconomyError::Overflow => "Слишком большая сумма.".into(),
        EconomyError::Storage(message) => format!("Ошибка хранилища: {message}"),
    }
}

fn player_uuid(source: &CommandSource) -> Option<u128> {
    match source {
        CommandSource::Player { player, .. } => Some(player.uuid()),
        _ => None,
    }
}

fn is_economy_admin(api: &OverloadAPI, source: &CommandSource) -> bool {
    match source {
        CommandSource::Console { .. } => true,
        CommandSource::Player { player, .. } => api.has_permission(player.uuid(), ECO_ADMIN_NODE),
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
    if !is_enabled() && matches!(root.as_str(), "bal" | "balance" | "pay" | "eco" | "baltop") {
        let _ = host
            .commands()
            .feedback(colored("Модуль economy отключён в конфигурации.", "red"));
        return Flow::Cancel;
    }
    let lines = match root.as_str() {
        "bal" | "balance" => handle_balance(host, api, event.source, event.command),
        "pay" => handle_pay(host, api, event.source, event.command),
        "eco" => handle_eco(host, api, event.source, event.command),
        "baltop" => handle_baltop(api),
        _ => return Flow::Continue,
    };
    for line in lines {
        let _ = host.commands().feedback(line);
    }
    Flow::Cancel
}

fn handle_balance(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    source: &CommandSource,
    invocation: &CommandInvocation,
) -> Vec<Text> {
    let explicit = word_arg(invocation, "player");
    let (target_uuid, target_name) = if let Some(name) = explicit {
        match api.resolve_player(host, name) {
            Some((uuid, resolved_name)) => (uuid, resolved_name),
            None => return vec![red(format!("Игрок {name} не найден."))],
        }
    } else if let Some(uuid) = player_uuid(source) {
        let name = api
            .sessions()
            .get(uuid)
            .map(|session| session.name)
            .unwrap_or_else(|| "игрок".into());
        (uuid, name)
    } else {
        return vec![plain("Использование: /bal [player]")];
    };
    let balance = api.format_balance(api.get_balance_unchecked(target_uuid));
    if explicit.is_some() {
        vec![green(format!("Баланс {target_name}: {balance}"))]
    } else {
        vec![green(format!("Баланс: {balance}"))]
    }
}

fn handle_pay(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    source: &CommandSource,
    invocation: &CommandInvocation,
) -> Vec<Text> {
    let Some(from_uuid) = player_uuid(source) else {
        return vec![red("Команда доступна только игроку.")];
    };
    if !api
        .sessions()
        .get(from_uuid)
        .is_some_and(|session| session.authenticated)
    {
        return vec![red("Сначала войдите в аккаунт: /login <пароль>")];
    }
    let Some(amount_raw) = word_arg(invocation, "amount") else {
        return vec![plain("Использование: /pay <player> <amount>")];
    };
    let Some((to_uuid, to_name)) = player_target_arg(host, api, invocation, "player") else {
        return vec![plain("Использование: /pay <player> <amount>")];
    };
    if to_uuid == from_uuid {
        return vec![red("Нельзя переводить деньги самому себе.")];
    }
    let cents = match parse_cents(amount_raw, false) {
        Ok(cents) => cents,
        Err(error) => return vec![red(error)],
    };
    let actor = actor_from_command_source(source).unwrap_or_else(trusted_core_actor);
    match api.transfer_with_actor(
        &actor,
        &Target::player(from_uuid),
        &Target::player(to_uuid),
        cents,
        "pay",
    ) {
        Ok(()) => {
            let sender_name = api
                .sessions()
                .get(from_uuid)
                .map(|session| session.name)
                .unwrap_or_else(|| "Игрок".into());
            if let Some(recipient) = host.player(to_uuid) {
                let _ = recipient.tell(
                    host,
                    green(format!(
                        "Вам перевёл {sender_name}: {}.",
                        api.format_balance(cents)
                    )),
                );
            }
            let balance = api.format_balance(api.get_balance_unchecked(from_uuid));
            vec![green(format!(
                "Переведено {to_name}: {}. Ваш баланс: {balance}.",
                api.format_balance(cents)
            ))]
        }
        Err(error) => vec![red(economy_error(error))],
    }
}

fn handle_eco(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    source: &CommandSource,
    invocation: &CommandInvocation,
) -> Vec<Text> {
    if !is_economy_admin(api, source) {
        return vec![red(format!(
            "Недостаточно прав: нужно право {ECO_ADMIN_NODE}."
        ))];
    }
    let action = invocation
        .literals
        .iter()
        .map(|literal| literal.to_ascii_lowercase())
        .find(|literal| matches!(literal.as_str(), "give" | "take" | "set"));
    let Some(action) = action else {
        return vec![plain("Использование: /eco give|take|set <player> <amount>")];
    };
    let (Some(target_name), Some(amount_raw)) = (
        word_arg(invocation, "player"),
        word_arg(invocation, "amount"),
    ) else {
        return vec![plain("Использование: /eco give|take|set <player> <amount>")];
    };
    let Some((uuid, name)) = api.resolve_player(host, target_name) else {
        return vec![red(format!("Игрок {target_name} не найден."))];
    };
    let allow_zero = action == "set";
    let cents = match parse_cents(amount_raw, allow_zero) {
        Ok(cents) => cents,
        Err(error) => return vec![red(error)],
    };
    let actor = actor_from_command_source(source).unwrap_or_else(trusted_core_actor);
    let result = match action.as_str() {
        "give" => api.deposit_with_actor(&actor, &Target::player(uuid), cents, "eco give"),
        "take" => api.withdraw_with_actor(&actor, &Target::player(uuid), cents, "eco take"),
        _ => api.set_balance_with_actor(&actor, &Target::player(uuid), cents, "eco set"),
    };
    match result {
        Ok(balance) => {
            let verb = match action.as_str() {
                "give" => "Выдано",
                "take" => "Снято",
                _ => "Установлен баланс",
            };
            vec![green(format!(
                "{verb} {name}: {}. Баланс: {}.",
                api.format_balance(cents),
                api.format_balance(balance)
            ))]
        }
        Err(error) => vec![red(economy_error(error))],
    }
}

fn handle_baltop(api: &OverloadAPI) -> Vec<Text> {
    let entries = api.top_balances_unchecked(10);
    if entries.is_empty() {
        return vec![yellow("Топ балансов пуст.")];
    }
    let mut lines = vec![yellow("Топ-10 балансов:")];
    for (index, (_uuid, name, cents)) in entries.into_iter().enumerate() {
        lines.push(plain(format!(
            "{}. {name} — {}",
            index + 1,
            api.format_balance(cents)
        )));
    }
    lines
}
