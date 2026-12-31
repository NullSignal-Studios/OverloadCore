//! Module contract and registry.

use std::collections::HashMap;
use std::sync::RwLock;

use mod_api::ServerHost;

use crate::{api::OverloadAPI, core::config::OverloadConfig};

/// Lifecycle status of a registered module.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModuleStatus {
    /// Not enabled (initial or disabled).
    Disabled,
    /// Enabled successfully.
    Enabled,
    /// Enable failed or a dependency is unavailable.
    Failed,
}

/// One pluggable OverloadCore module. Modules are zero-sized or hold interior-mutable state
/// (`Mutex`/`Atomic*`), because hooks reach them through `&'static` references.
pub trait OverloadModule: Send + Sync {
    /// Stable module name used in logs and in the config file.
    fn name(&self) -> &'static str;

    /// Optional modules this module requires. Dependencies are validated before enable;
    /// a module is not enabled when a required dependency is unavailable.
    fn dependencies(&self) -> &'static [&'static str] {
        &[]
    }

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
    statuses: RwLock<HashMap<&'static str, ModuleStatus>>,
}

impl ModuleRegistry {
    pub fn new(modules: Vec<&'static dyn crate::core::module::OverloadModule>) -> Self {
        let mut statuses = HashMap::new();
        for module in &modules {
            statuses.insert(module.name(), ModuleStatus::Disabled);
        }
        Self {
            modules,
            statuses: RwLock::new(statuses),
        }
    }

    pub fn modules(&self) -> &[&'static dyn OverloadModule] {
        &self.modules
    }

    pub fn names(&self) -> Vec<&'static str> {
        self.modules.iter().map(|module| module.name()).collect()
    }

    /// Current lifecycle status of a module (defaults to `Disabled`).
    pub fn status(&self, name: &str) -> ModuleStatus {
        self.statuses
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .get(name)
            .copied()
            .unwrap_or(ModuleStatus::Disabled)
    }

    fn set_status(&self, name: &'static str, status: ModuleStatus) {
        let mut statuses = self
            .statuses
            .write()
            .unwrap_or_else(|error| error.into_inner());
        statuses.insert(name, status);
    }

    fn find(&self, name: &str) -> Option<&'static dyn OverloadModule> {
        self.modules
            .iter()
            .copied()
            .find(|module| module.name() == name)
    }

    fn dependency_error(&self, module: &dyn OverloadModule) -> Option<String> {
        for dependency in module.dependencies() {
            if self.status(dependency) != ModuleStatus::Enabled {
                return Some(format!(
                    "module `{}` requires dependency `{}` which is not enabled",
                    module.name(),
                    dependency
                ));
            }
        }
        None
    }

    /// Enables every registered module and returns each outcome for logging.
    /// Dependencies are validated before a module is enabled.
    pub fn enable_all(
        &self,
        api: &OverloadAPI,
        config: &OverloadConfig,
    ) -> Vec<(&'static str, Result<(), String>)> {
        let mut results = Vec::with_capacity(self.modules.len());
        for module in &self.modules {
            let name = module.name();
            if let Some(error) = self.dependency_error(module) {
                self.set_status(name, ModuleStatus::Failed);
                results.push((name, Err(error)));
                continue;
            }
            let outcome = module.on_enable(api, config);
            match outcome {
                Ok(()) => self.set_status(name, ModuleStatus::Enabled),
                Err(_) => self.set_status(name, ModuleStatus::Failed),
            }
            results.push((name, outcome));
        }
        results
    }

    pub fn disable_all(&self, api: &OverloadAPI) {
        for module in self.modules.iter().rev() {
            module.on_disable(api);
            self.set_status(module.name(), ModuleStatus::Disabled);
        }
    }

    pub fn tick_all(&self, host: &mut dyn ServerHost, api: &OverloadAPI, config: &OverloadConfig) {
        for module in &self.modules {
            if self.status(module.name()) == ModuleStatus::Enabled {
                module.on_tick(host, api, config);
            }
        }
    }

    /// Reloads a single module: disables it (if enabled), then re-enables it.
    /// Returns an error if the module is unknown or a dependency is unavailable.
    pub fn reload_module(
        &self,
        api: &OverloadAPI,
        config: &OverloadConfig,
        name: &str,
    ) -> Result<(), String> {
        let module = self
            .find(name)
            .ok_or_else(|| format!("unknown module `{name}`"))?;
        if let Some(error) = self.dependency_error(module) {
            self.set_status(module.name(), ModuleStatus::Failed);
            return Err(error);
        }
        if self.status(name) == ModuleStatus::Enabled {
            module.on_disable(api);
        }
        let outcome = module.on_enable(api, config);
        match outcome {
            Ok(()) => {
                self.set_status(module.name(), ModuleStatus::Enabled);
                Ok(())
            }
            Err(error) => {
                self.set_status(module.name(), ModuleStatus::Failed);
                Err(error)
            }
        }
    }

    /// Reloads all modules except the named one (used by hot reload).
    pub fn reload_all_except(
        &self,
        api: &OverloadAPI,
        config: &OverloadConfig,
        except: &str,
    ) -> Vec<(&'static str, Result<(), String>)> {
        let mut results = Vec::with_capacity(self.modules.len());
        for module in &self.modules {
            let name = module.name();
            if name == except {
                results.push((name, Ok(())));
                continue;
            }
            let outcome = self.reload_module(api, config, name);
            results.push((name, outcome));
        }
        results
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestModule {
        name: &'static str,
        deps: &'static [&'static str],
        enable_result: std::sync::atomic::AtomicBool,
        enable_calls: std::sync::atomic::AtomicUsize,
        disable_calls: std::sync::atomic::AtomicUsize,
    }

    impl TestModule {
        fn ok(name: &'static str, deps: &'static [&'static str]) -> Self {
            Self {
                name,
                deps,
                enable_result: std::sync::atomic::AtomicBool::new(true),
                enable_calls: std::sync::atomic::AtomicUsize::new(0),
                disable_calls: std::sync::atomic::AtomicUsize::new(0),
            }
        }
    }

    impl OverloadModule for TestModule {
        fn name(&self) -> &'static str {
            self.name
        }
        fn dependencies(&self) -> &'static [&'static str] {
            self.deps
        }
        fn on_enable(&self, _api: &OverloadAPI, _config: &OverloadConfig) -> Result<(), String> {
            self.enable_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if self.enable_result.load(std::sync::atomic::Ordering::SeqCst) {
                Ok(())
            } else {
                Err("enable failed".into())
            }
        }
        fn on_disable(&self, _api: &OverloadAPI) {
            self.disable_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    #[test]
    fn enable_all_sets_status() {
        // Leak to obtain 'static lifetime for the test module.
        let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
        let registry = ModuleRegistry::new(vec![module]);
        let api = OverloadAPI::new();
        let config = OverloadConfig::default();
        let results = registry.enable_all(&api, &config);
        assert_eq!(results.len(), 1);
        assert!(results[0].1.is_ok());
        assert_eq!(registry.status("alpha"), ModuleStatus::Enabled);
    }

    #[test]
    fn disable_all_marks_disabled() {
        let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
        let registry = ModuleRegistry::new(vec![module]);
        let api = OverloadAPI::new();
        let config = OverloadConfig::default();
        registry.enable_all(&api, &config);
        registry.disable_all(&api);
        assert_eq!(registry.status("alpha"), ModuleStatus::Disabled);
    }

    #[test]
    fn reload_module_calls_disable_then_enable() {
        let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
        let registry = ModuleRegistry::new(vec![module]);
        let api = OverloadAPI::new();
        let config = OverloadConfig::default();
        registry.enable_all(&api, &config);
        let before_enable = module
            .enable_calls
            .load(std::sync::atomic::Ordering::SeqCst);
        let before_disable = module
            .disable_calls
            .load(std::sync::atomic::Ordering::SeqCst);
        registry.reload_module(&api, &config, "alpha").unwrap();
        assert_eq!(
            module
                .disable_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            before_disable + 1
        );
        assert_eq!(
            module
                .enable_calls
                .load(std::sync::atomic::Ordering::SeqCst),
            before_enable + 1
        );
        assert_eq!(registry.status("alpha"), ModuleStatus::Enabled);
    }

    #[test]
    fn reload_unknown_module_errors() {
        let registry = ModuleRegistry::new(vec![]);
        let api = OverloadAPI::new();
        let config = OverloadConfig::default();
        assert!(registry.reload_module(&api, &config, "nope").is_err());
    }

    #[test]
    fn dependency_failure_prevents_enable() {
        let dep = Box::leak(Box::new(TestModule::ok("dep", &[])));
        // dep will fail to enable
        dep.enable_result
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let child = Box::leak(Box::new(TestModule::ok("child", &["dep"])));
        let registry = ModuleRegistry::new(vec![dep, child]);
        let api = OverloadAPI::new();
        let config = OverloadConfig::default();
        let results = registry.enable_all(&api, &config);
        // dep failed
        assert!(results[0].1.is_err());
        // child not enabled because dependency failed
        assert!(results[1].1.is_err());
        assert_eq!(registry.status("child"), ModuleStatus::Failed);
    }

    #[test]
    fn reload_module_respects_dependency() {
        let dep = Box::leak(Box::new(TestModule::ok("dep", &[])));
        let child = Box::leak(Box::new(TestModule::ok("child", &["dep"])));
        let registry = ModuleRegistry::new(vec![dep, child]);
        let api = OverloadAPI::new();
        let config = OverloadConfig::default();
        registry.enable_all(&api, &config);
        // disable dependency manually
        registry.disable_all(&api); // all disabled
                                    // re-enable dep only
        registry.reload_module(&api, &config, "dep").unwrap();
        // child reload should fail because dep? dep is enabled, so ok
        assert!(registry.reload_module(&api, &config, "child").is_ok());
    }
}
