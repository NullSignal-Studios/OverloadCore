//! Player authorization module (registered by the core; hooks are wired in the auth stage).

use crate::{
    api::OverloadAPI,
    core::{config::OverloadConfig, module::OverloadModule},
};

pub struct AuthModule;

pub static AUTH: AuthModule = AuthModule;

impl OverloadModule for AuthModule {
    fn name(&self) -> &'static str {
        "auth"
    }

    fn on_enable(&self, _api: &OverloadAPI, _config: &OverloadConfig) -> Result<(), String> {
        Ok(())
    }

    fn on_disable(&self, _api: &OverloadAPI) {}
}
