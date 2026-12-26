//! Connection limiter module (registered by the core; hooks are wired in the anti-bot stage).

use crate::{
    api::OverloadAPI,
    core::{config::OverloadConfig, module::OverloadModule},
};

pub struct AntiBotModule;

pub static ANTIBOT: AntiBotModule = AntiBotModule;

impl OverloadModule for AntiBotModule {
    fn name(&self) -> &'static str {
        "antibot"
    }

    fn on_enable(&self, _api: &OverloadAPI, _config: &OverloadConfig) -> Result<(), String> {
        Ok(())
    }

    fn on_disable(&self, _api: &OverloadAPI) {}
}
