//! Personal UI/system locale preference (`/locale`), independent of chat_translate.

use mod_api::{
    Command, CommandArgumentValue, CommandInvocation, CommandSource, Flow, RegisterCommandsEvent,
    RunModCommandEvent, ServerHost, Text,
};

use crate::{
    api::{
        OverloadAPI,
        text::{colored, plain},
    },
    core::{config::OverloadConfig, locale, module::OverloadModule},
};

pub struct LocaleModule;
impl OverloadModule for LocaleModule {
    fn name(&self) -> &'static str {
        "locale"
    }
    fn on_enable(
        &self,
        _api: &OverloadAPI,
        _config: &crate::core::config::OverloadConfig,
    ) -> Result<(), String> {
        Ok(())
    }
    fn on_disable(&self, _api: &OverloadAPI) {}
}

pub static LOCALE: LocaleModule = LocaleModule;

const NODE_USE: &str = "overload.locale.use";

pub fn is_enabled() -> bool {
    true
}

pub fn register_commands(event: &mut RegisterCommandsEvent<'_>) {
    event
        .commands
        .push(Command::new("locale [code:word]").alias("language"));
}

fn word_arg<'a>(invocation: &'a CommandInvocation, name: &str) -> Option<&'a str> {
    invocation
        .arguments
        .iter()
        .find(|a| a.name == name)
        .and_then(|a| match &a.value {
            CommandArgumentValue::String(v) => Some(v.as_str()),
            _ => None,
        })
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
    if root.to_ascii_lowercase() != "locale" && root.to_ascii_lowercase() != "language" {
        return Flow::Continue;
    }
    let lines = handle(host, api, event.source, event.command);
    for line in lines {
        let _ = host.commands().feedback(line);
    }
    Flow::Cancel
}

fn handle(
    _host: &mut dyn ServerHost,
    api: &OverloadAPI,
    source: &CommandSource,
    invocation: &CommandInvocation,
) -> Vec<Text> {
    let Some(uuid) = player_uuid(source) else {
        // console: print current default? just usage
        return vec![plain("Usage: /locale <en|ru>")];
    };
    if let Some(code) = word_arg(invocation, "code") {
        let code = code.trim().to_ascii_lowercase();
        if code != "en" && code != "ru" {
            return vec![colored(
                locale::t("en", "locale.invalid", &[("code", &code)]),
                "red",
            )];
        }
        if let Err(e) = api.set_player_locale_core(uuid, &code) {
            return vec![colored(format!("Failed: {e}"), "red")];
        }
        let cfg_locale = "en"; // best-effort; caller may pass config locale separately
        let _ = cfg_locale;
        vec![colored(
            locale::t(&code, "locale.changed", &[("code", &code)]),
            "green",
        )]
    } else {
        let pref = api.player_locale(uuid).unwrap_or_else(|| "auto".into());
        vec![plain(format!("Your locale: {pref}"))]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn locale_module_name() {
        assert_eq!(LOCALE.name(), "locale");
    }
}
