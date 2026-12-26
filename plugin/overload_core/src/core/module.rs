//! Module contract and registry.

use mod_api::ServerHost;

use crate::{
    api::OverloadAPI,
    core::config::OverloadConfig,
};

/// One pluggable OverloadCore module. Modules are zero-sized or hold interior-mutable state
/// (`Mutex`/`Atomic*`), because hooks reach them through `&'static` references.
pub trait OverloadModule: Send + Sync {
    /// Stable module name used in logs and in the config file.
    fn name(&self) -> &'static str;

    /// Called once at server start (and on reload). Must apply the module's config section;
    /// a disabled module disables its checks in the API and returns `Ok(())`.
    fn on_enable(&self, api: &OverloadAPI, config: &OverloadConfig) -> Result<(), String>;

    /// Called when the server stops or the module is unloaded.
    fn on_disable(&self, api: &OverloadAPI);

    /// Called at the end of every server tick; modules do periodic work here.
    fn on_tick(&self, _host: &mut dyn ServerHost, _api: &OverloadAPI, _config: &OverloadConfig) {}
}

/// Ordered registry of native modules.
pub struct ModuleRegistry {
    modules: Vec<&'static dyn OverloadModule>,
}

impl ModuleRegistry {
    pub fn new(modules: Vec<&'static dyn OverloadModule>) -> Self {
        Self { modules }
    }

    pub fn modules(&self) -> &[&'static dyn OverloadModule] {
        &self.modules
    }

    pub fn names(&self) -> Vec<&'static str> {
        self.modules.iter().map(|module| module.name()).collect()
    }

    /// Enables every registered module and returns each outcome for logging.
    pub fn enable_all(
        &self,
        api: &OverloadAPI,
        config: &OverloadConfig,
    ) -> Vec<(&'static str, Result<(), String>)> {
        self.modules
            .iter()
            .map(|module| (module.name(), module.on_enable(api, config)))
            .collect()
    }

    pub fn disable_all(&self, api: &OverloadAPI) {
        for module in &self.modules {
            module.on_disable(api);
        }
    }

    pub fn tick_all(&self, host: &mut dyn ServerHost, api: &OverloadAPI, config: &OverloadConfig) {
        for module in &self.modules {
            module.on_tick(host, api, config);
        }
    }
}
