//! Console logger for modules. Audit events go to SQLite through [`crate::api::OverloadAPI::audit`].

use mod_api::{ConsoleLevel, ServerHost};

use crate::api::OverloadAPI;
use crate::core::module::ModuleContext;

#[derive(Clone, Copy, Debug, Default)]
pub struct Logger;

impl Logger {
    pub fn new() -> Self {
        Self
    }

    /// Writes one line to the server log. Horizon prefixes it with `[mod_id] ` itself, so the
    /// message must not carry that prefix again.
    pub fn console(
        &self,
        host: &mut dyn ServerHost,
        level: ConsoleLevel,
        message: impl AsRef<str>,
    ) {
        let _ = host
            .messages()
            .console_log(crate::api::MOD_ID, level, message.as_ref());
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

/// Public logging facade for Extras. Wraps the existing [`Logger`] and tags messages with a source
/// name derived from a validated ModuleContext.
#[derive(Clone, Copy)]
pub struct LoggingApi<'a> {
    pub(crate) api: &'a OverloadAPI,
    pub(crate) logger: Logger,
    pub(crate) source: &'static str,
    pub(crate) context: ModuleContext,
}

impl<'a> LoggingApi<'a> {
    pub fn source(&self) -> &'static str {
        self.source
    }

    fn validate(&self) -> Result<(), LogError> {
        let _ = self
            .api
            .validated_module_actor(&self.context)
            .map_err(|_| LogError::InvalidContext)?;
        Ok(())
    }

    pub fn debug(
        &self,
        host: &mut dyn ServerHost,
        message: impl AsRef<str>,
    ) -> Result<(), LogError> {
        self.validate()?;
        self.logger.console(
            host,
            ConsoleLevel::Info,
            format!("[DEBUG] [{}] {}", self.source, message.as_ref()),
        );
        Ok(())
    }

    pub fn info(
        &self,
        host: &mut dyn ServerHost,
        message: impl AsRef<str>,
    ) -> Result<(), LogError> {
        self.validate()?;
        self.logger.console(
            host,
            ConsoleLevel::Info,
            format!("[{}] {}", self.source, message.as_ref()),
        );
        Ok(())
    }

    pub fn warn(
        &self,
        host: &mut dyn ServerHost,
        message: impl AsRef<str>,
    ) -> Result<(), LogError> {
        self.validate()?;
        self.logger.console(
            host,
            ConsoleLevel::Warn,
            format!("[{}] {}", self.source, message.as_ref()),
        );
        Ok(())
    }

    pub fn error(
        &self,
        host: &mut dyn ServerHost,
        message: impl AsRef<str>,
    ) -> Result<(), LogError> {
        self.validate()?;
        self.logger.console(
            host,
            ConsoleLevel::Error,
            format!("[{}] {}", self.source, message.as_ref()),
        );
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogError {
    InvalidContext,
    Forbidden,
}

impl std::fmt::Display for LogError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidContext => f.write_str("invalid context"),
            Self::Forbidden => f.write_str("forbidden"),
        }
    }
}

impl std::error::Error for LogError {}
