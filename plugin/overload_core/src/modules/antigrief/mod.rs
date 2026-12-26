//! Anti-grief module (registered by the core; hooks are wired in the anti-grief stage).

use crate::{
    api::OverloadAPI,
    core::{config::OverloadConfig, module::OverloadModule},
};

pub struct AntiGriefModule;

pub static ANTIGRIEF: AntiGriefModule = AntiGriefModule;

impl OverloadModule for AntiGriefModule {
    fn name(&self) -> &'static str {
        "antigrief"
    }

    fn on_enable(&self, _api: &OverloadAPI, _config: &OverloadConfig) -> Result<(), String> {
        Ok(())
    }

    fn on_disable(&self, _api: &OverloadAPI) {}
}
