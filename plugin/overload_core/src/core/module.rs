//! Module contract and registry.

use std::collections::{HashMap, VecDeque};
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

    fn dependents_of(&self, name: &str) -> Vec<&'static str> {
        self.modules
            .iter()
            .filter(|module| module.dependencies().contains(&name))
            .map(|module| module.name())
            .collect()
    }

    fn dependency_error(&self, module: &dyn OverloadModule) -> Option<String> {
        for dependency in module.dependencies() {
            if self.find(dependency).is_none() {
                return Some(format!(
                    "module `{}` requires unknown dependency `{}`",
                    module.name(),
                    dependency
                ));
            }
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

    /// Topological order of registered modules based on declared dependencies.
    /// Returns `Ok(order)` when the graph is acyclic.
    /// Returns `Err((safe_order, cycle_nodes))` when a cycle (or a dependency on a cycle)
    /// is detected; `safe_order` contains the modules that can still be ordered.
    fn topological_order(&self) -> Result<Vec<usize>, (Vec<usize>, Vec<&'static str>)> {
        let index: HashMap<&str, usize> = self
            .modules
            .iter()
            .enumerate()
            .map(|(i, module)| (module.name(), i))
            .collect();
        let mut in_degree = vec![0usize; self.modules.len()];
        let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); self.modules.len()];

        for (i, module) in self.modules.iter().enumerate() {
            for dependency in module.dependencies() {
                if let Some(&dep_index) = index.get(dependency) {
                    in_degree[i] += 1;
                    dependents[dep_index].push(i);
                }
            }
        }

        let mut queue: VecDeque<usize> = in_degree
            .iter()
            .enumerate()
            .filter_map(|(i, degree)| if *degree == 0 { Some(i) } else { None })
            .collect();
        let mut order = Vec::with_capacity(self.modules.len());

        while let Some(node) = queue.pop_front() {
            order.push(node);
            for &dependent in &dependents[node] {
                in_degree[dependent] = in_degree[dependent].saturating_sub(1);
                if in_degree[dependent] == 0 {
                    queue.push_back(dependent);
                }
            }
        }

        if order.len() != self.modules.len() {
            let cycle_nodes: Vec<&'static str> = in_degree
                .iter()
                .enumerate()
                .filter_map(|(i, degree)| {
                    if *degree > 0 {
                        Some(self.modules[i].name())
                    } else {
                        None
                    }
                })
                .collect();
            return Err((order, cycle_nodes));
        }
        Ok(order)
    }

    /// Enables a single module idempotently.
    pub fn enable_module(
        &self,
        api: &OverloadAPI,
        config: &OverloadConfig,
        name: &str,
    ) -> Result<(), String> {
        if self.status(name) == ModuleStatus::Enabled {
            return Ok(());
        }
        let module = self
            .find(name)
            .ok_or_else(|| format!("unknown module `{name}`"))?;
        if let Some(error) = self.dependency_error(module) {
            self.set_status(module.name(), ModuleStatus::Failed);
            return Err(error);
        }
        if self.status(name) == ModuleStatus::Failed {
            module.on_disable(api);
        }
        let outcome = module.on_enable(api, config);
        match outcome {
            Ok(()) => {
                self.set_status(module.name(), ModuleStatus::Enabled);
                Ok(())
            }
            Err(error) => {
                module.on_disable(api);
                self.set_status(module.name(), ModuleStatus::Failed);
                Err(error)
            }
        }
    }

    /// Disables a single module idempotently, including dependents.
    pub fn disable_module(&self, api: &OverloadAPI, name: &str) -> Result<(), String> {
        // Existence check first.
        if self.find(name).is_none() {
            return Err(format!("unknown module `{name}`"));
        }
        if self.status(name) == ModuleStatus::Disabled {
            return Ok(());
        }
        for dependent in self.dependents_of(name) {
            let _ = self.disable_module(api, dependent);
        }
        if let Some(module) = self.find(name) {
            module.on_disable(api);
        }
        self.set_status(name, ModuleStatus::Disabled);
        Ok(())
    }

    /// Enables every registered module and returns each outcome for logging.
    /// Dependencies are validated and ordering is topological (not registration order).
    pub fn enable_all(
        &self,
        api: &OverloadAPI,
        config: &OverloadConfig,
    ) -> Vec<(&'static str, Result<(), String>)> {
        let mut results = Vec::with_capacity(self.modules.len());

        let (safe_order, cycle_nodes) = match self.topological_order() {
            Ok(order) => (order, Vec::new()),
            Err((partial, cycle)) => (partial, cycle),
        };

        if !cycle_nodes.is_empty() {
            let message = format!("cyclic dependency detected: {}", cycle_nodes.join(", "));
            for name in &cycle_nodes {
                if let Some(module) = self.find(name) {
                    self.set_status(module.name(), ModuleStatus::Failed);
                    results.push((module.name(), Err(message.clone())));
                }
            }
        }

        for &index in &safe_order {
            let module = self.modules[index];
            // Skip modules that depend on a failed/cyclic dependency.
            if self.status(module.name()) == ModuleStatus::Failed {
                continue;
            }
            let outcome = self.enable_module(api, config, module.name());
            results.push((module.name(), outcome));
        }

        // Ensure every module appears exactly once in results.
        for module in &self.modules {
            let name = module.name();
            if !results.iter().any(|(result_name, _)| *result_name == name) {
                if self.status(name) != ModuleStatus::Failed {
                    self.set_status(name, ModuleStatus::Failed);
                }
                if !results.iter().any(|(result_name, _)| *result_name == name) {
                    results.push((name, Err("module was not processed".into())));
                }
            }
        }

        results
    }

    pub fn disable_all(&self, api: &OverloadAPI) {
        let order = self
            .topological_order()
            .unwrap_or_else(|(partial, _)| partial);
        for &index in order.iter().rev() {
            let module = self.modules[index];
            let _ = self.disable_module(api, module.name());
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
        if self.find(name).is_none() {
            return Err(format!("unknown module `{name}`"));
        }
        if let Some(error) = self.dependency_error(self.find(name).unwrap()) {
            for dependent in self.dependents_of(name) {
                let _ = self.disable_module(api, dependent);
            }
            if self.status(name) == ModuleStatus::Enabled {
                if let Some(module) = self.find(name) {
                    module.on_disable(api);
                }
            }
            self.set_status(name, ModuleStatus::Failed);
            return Err(error);
        }
        if self.status(name) == ModuleStatus::Enabled {
            if let Some(module) = self.find(name) {
                module.on_disable(api);
            }
        }
        let module = self.find(name).unwrap();
        let outcome = module.on_enable(api, config);
        match outcome {
            Ok(()) => {
                self.set_status(module.name(), ModuleStatus::Enabled);
                Ok(())
            }
            Err(error) => {
                if let Some(module) = self.find(name) {
                    module.on_disable(api);
                }
                self.set_status(name, ModuleStatus::Failed);
                for dependent in self.dependents_of(name) {
                    let _ = self.disable_module(api, dependent);
                }
                Err(error)
            }
        }
    }

    /// Reloads only the modules affected by a set of changed config sections,
    /// plus their dependents. Returns outcomes for each reloaded module.
    /// Unknown names are reported explicitly.
    pub fn reload_affected(
        &self,
        api: &OverloadAPI,
        config: &OverloadConfig,
        affected: &[&'static str],
    ) -> Vec<(&'static str, Result<(), String>)> {
        let mut to_reload: Vec<&'static str> = Vec::new();
        let mut unknown: Vec<&str> = Vec::new();
        for name in affected {
            if self.find(name).is_some() {
                if !to_reload.contains(name) {
                    to_reload.push(*name);
                }
            } else {
                unknown.push(name);
            }
        }
        // Expand with dependents.
        let mut changed = true;
        while changed {
            changed = false;
            let current: Vec<&'static str> = to_reload.clone();
            for name in current {
                for dependent in self.dependents_of(name) {
                    if !to_reload.contains(&dependent) {
                        to_reload.push(dependent);
                        changed = true;
                    }
                }
            }
        }
        // Sort by topological order for correct dependency ordering.
        let order = self
            .topological_order()
            .map(|o| o)
            .unwrap_or_else(|(partial, _)| partial);
        let mut results = Vec::new();
        for unknown_name in &unknown {
            results.push((
                *unknown_name,
                Err(format!("unknown module `{unknown_name}`")),
            ));
        }
        for &index in &order {
            let name = self.modules[index].name();
            if to_reload.contains(&name) {
                let outcome = self.reload_module(api, config, name);
                results.push((name, outcome));
            }
        }
        results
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
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct TestModule {
        name: &'static str,
        deps: &'static [&'static str],
        enable_result: AtomicBool,
        enable_calls: AtomicUsize,
        disable_calls: AtomicUsize,
        cleanup_on_disable: AtomicUsize,
    }

    impl TestModule {
        fn ok(name: &'static str, deps: &'static [&'static str]) -> Self {
            Self {
                name,
                deps,
                enable_result: AtomicBool::new(true),
                enable_calls: AtomicUsize::new(0),
                disable_calls: AtomicUsize::new(0),
                cleanup_on_disable: AtomicUsize::new(0),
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
            self.enable_calls.fetch_add(1, Ordering::SeqCst);
            if self.enable_result.load(Ordering::SeqCst) {
                Ok(())
            } else {
                Err("enable failed".into())
            }
        }
        fn on_disable(&self, _api: &OverloadAPI) {
            self.disable_calls.fetch_add(1, Ordering::SeqCst);
            self.cleanup_on_disable.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn repeated_enable_is_idempotent() {
        let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
        let registry = ModuleRegistry::new(vec![module]);
        let api = OverloadAPI::new();
        let config = OverloadConfig::default();
        registry.enable_module(&api, &config, "alpha").unwrap();
        let calls_before = module.enable_calls.load(Ordering::SeqCst);
        registry.enable_module(&api, &config, "alpha").unwrap();
        assert_eq!(module.enable_calls.load(Ordering::SeqCst), calls_before);
        assert_eq!(registry.status("alpha"), ModuleStatus::Enabled);
    }

    #[test]
    fn repeated_disable_is_idempotent() {
        let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
        let registry = ModuleRegistry::new(vec![module]);
        let api = OverloadAPI::new();
        let config = OverloadConfig::default();
        registry.enable_module(&api, &config, "alpha").unwrap();
        registry.disable_module(&api, "alpha").unwrap();
        let calls_before = module.disable_calls.load(Ordering::SeqCst);
        registry.disable_module(&api, "alpha").unwrap();
        assert_eq!(module.disable_calls.load(Ordering::SeqCst), calls_before);
        assert_eq!(registry.status("alpha"), ModuleStatus::Disabled);
    }

    #[test]
    fn failed_enable_cleans_up() {
        let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
        module.enable_result.store(false, Ordering::SeqCst);
        let registry = ModuleRegistry::new(vec![module]);
        let api = OverloadAPI::new();
        let config = OverloadConfig::default();
        assert!(registry.enable_module(&api, &config, "alpha").is_err());
        assert_eq!(registry.status("alpha"), ModuleStatus::Failed);
        assert_eq!(module.cleanup_on_disable.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn disable_unknown_module_errors() {
        let registry = ModuleRegistry::new(vec![]);
        let api = OverloadAPI::new();
        let result = registry.disable_module(&api, "missing");
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("unknown module"));
    }

    #[test]
    fn multiple_dependencies() {
        let dep1 = Box::leak(Box::new(TestModule::ok("dep1", &[])));
        let dep2 = Box::leak(Box::new(TestModule::ok("dep2", &[])));
        let child = Box::leak(Box::new(TestModule::ok("child", &["dep1", "dep2"])));
        let registry = ModuleRegistry::new(vec![dep1, dep2, child]);
        let api = OverloadAPI::new();
        let config = OverloadConfig::default();
        let results = registry.enable_all(&api, &config);
        assert!(results.iter().all(|r| r.1.is_ok()), "{:?}", results);
        assert_eq!(registry.status("child"), ModuleStatus::Enabled);
    }

    #[test]
    fn dependency_loss_disables_dependent() {
        let dep = Box::leak(Box::new(TestModule::ok("dep", &[])));
        let child = Box::leak(Box::new(TestModule::ok("child", &["dep"])));
        let registry = ModuleRegistry::new(vec![dep, child]);
        let api = OverloadAPI::new();
        let config = OverloadConfig::default();
        registry.enable_all(&api, &config);
        assert_eq!(registry.status("child"), ModuleStatus::Enabled);
        registry.disable_module(&api, "dep").unwrap();
        assert_eq!(registry.status("dep"), ModuleStatus::Disabled);
        assert_eq!(registry.status("child"), ModuleStatus::Disabled);
    }

    #[test]
    fn later_registered_dependency_enables_in_order() {
        let child = Box::leak(Box::new(TestModule::ok("child", &["dep"])));
        let dep = Box::leak(Box::new(TestModule::ok("dep", &[])));
        let registry = ModuleRegistry::new(vec![child, dep]);
        let api = OverloadAPI::new();
        let config = OverloadConfig::default();
        let results = registry.enable_all(&api, &config);
        assert!(results.iter().all(|r| r.1.is_ok()), "{:?}", results);
        assert_eq!(registry.status("child"), ModuleStatus::Enabled);
        assert_eq!(registry.status("dep"), ModuleStatus::Enabled);
    }

    #[test]
    fn cyclic_dependency_with_independent_chain() {
        let a = Box::leak(Box::new(TestModule::ok("a", &["b"])));
        let b = Box::leak(Box::new(TestModule::ok("b", &["a"])));
        let c = Box::leak(Box::new(TestModule::ok("c", &[])));
        let d = Box::leak(Box::new(TestModule::ok("d", &["c"])));
        let registry = ModuleRegistry::new(vec![a, b, c, d]);
        let api = OverloadAPI::new();
        let config = OverloadConfig::default();
        let results = registry.enable_all(&api, &config);
        // cyclic modules a,b should fail
        assert!(results
            .iter()
            .any(|(n, r)| (*n == "a" || *n == "b") && r.is_err()));
        // independent chain c,d should succeed
        assert!(results.iter().any(|(n, r)| *n == "c" && r.is_ok()));
        assert!(results.iter().any(|(n, r)| *n == "d" && r.is_ok()));
        assert_eq!(registry.status("c"), ModuleStatus::Enabled);
        assert_eq!(registry.status("d"), ModuleStatus::Enabled);
    }

    #[test]
    fn unknown_dependency_fails() {
        let module = Box::leak(Box::new(TestModule::ok("alpha", &["missing"])));
        let registry = ModuleRegistry::new(vec![module]);
        let api = OverloadAPI::new();
        let config = OverloadConfig::default();
        let result = registry.enable_module(&api, &config, "alpha");
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("unknown dependency"));
    }

    #[test]
    fn missing_dependency_status_fails() {
        let dep = Box::leak(Box::new(TestModule::ok("dep", &[])));
        dep.enable_result.store(false, Ordering::SeqCst);
        let child = Box::leak(Box::new(TestModule::ok("child", &["dep"])));
        let registry = ModuleRegistry::new(vec![dep, child]);
        let api = OverloadAPI::new();
        let config = OverloadConfig::default();
        registry.enable_all(&api, &config);
        assert_eq!(registry.status("child"), ModuleStatus::Failed);
    }

    #[test]
    fn repeated_failed_cleanup() {
        let module = Box::leak(Box::new(TestModule::ok("alpha", &[])));
        module.enable_result.store(false, Ordering::SeqCst);
        let registry = ModuleRegistry::new(vec![module]);
        let api = OverloadAPI::new();
        let config = OverloadConfig::default();
        assert!(registry.enable_module(&api, &config, "alpha").is_err());
        let cleanup_before = module.cleanup_on_disable.load(Ordering::SeqCst);
        // retry after fixing result
        module.enable_result.store(true, Ordering::SeqCst);
        registry.enable_module(&api, &config, "alpha").unwrap();
        assert_eq!(registry.status("alpha"), ModuleStatus::Enabled);
        assert!(module.cleanup_on_disable.load(Ordering::SeqCst) >= cleanup_before);
    }

    #[test]
    fn reload_unknown_in_affected() {
        let registry = ModuleRegistry::new(vec![]);
        let api = OverloadAPI::new();
        let config = OverloadConfig::default();
        let results = registry.reload_affected(&api, &config, &["nope"]);
        assert!(results.iter().any(|(n, r)| *n == "nope" && r.is_err()));
    }

    #[test]
    fn reload_dependency_failure_disables_dependents() {
        let dep = Box::leak(Box::new(TestModule::ok("dep", &[])));
        let child = Box::leak(Box::new(TestModule::ok("child", &["dep"])));
        let registry = ModuleRegistry::new(vec![dep, child]);
        let api = OverloadAPI::new();
        let config = OverloadConfig::default();
        registry.enable_all(&api, &config);
        // make dep fail on reload
        dep.enable_result.store(false, Ordering::SeqCst);
        let result = registry.reload_module(&api, &config, "dep");
        assert!(result.is_err());
        assert_eq!(registry.status("dep"), ModuleStatus::Failed);
        assert_eq!(registry.status("child"), ModuleStatus::Disabled);
    }

    #[test]
    fn reload_affected_partial() {
        let a = Box::leak(Box::new(TestModule::ok("a", &[])));
        let b = Box::leak(Box::new(TestModule::ok("b", &["a"])));
        let registry = ModuleRegistry::new(vec![a, b]);
        let api = OverloadAPI::new();
        let config = OverloadConfig::default();
        registry.enable_all(&api, &config);
        let results = registry.reload_affected(&api, &config, &["a"]);
        let names: Vec<&str> = results.iter().map(|r| r.0).collect();
        assert!(names.contains(&"a"));
        assert!(names.contains(&"b"));
    }
}
