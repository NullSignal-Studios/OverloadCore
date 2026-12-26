//! Console logger for modules. Audit events go to SQLite through [`crate::api::OverloadAPI::audit`].

use mod_api::{ConsoleLevel, ServerHost};

use crate::api::MOD_ID;

#[derive(Clone, Copy, Debug, Default)]
pub struct Logger;

impl Logger {
    pub fn new() -> Self {
        Self
    }

    /// Writes one prefixed line to the server log.
    pub fn console(&self, host: &mut dyn ServerHost, level: ConsoleLevel, message: impl AsRef<str>) {
        let line = format!("[{}] {}", MOD_ID, message.as_ref());
        let _ = host.messages().console_log(MOD_ID, level, &line);
    }

    pub fn info(&self, host: &mut dyn ServerHost, message: impl AsRef<str>) {
        self.console(host, ConsoleLevel::Info, message);
    }

    pub fn warn(&self, host: &mut dyn ServerHost, message: impl AsRef<str>) {
        self.console(host, ConsoleLevel::Warn, message);
    }

    pub fn error(&self, host: &mut dyn ServerHost, message: impl AsRef<str>) {
        self.console(host, ConsoleLevel::Error, message);
    }
}
