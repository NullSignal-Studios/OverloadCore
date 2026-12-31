//! Module contract and registry.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Mutex, RwLock};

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
    cleanup_required: RwLock<HashMap<&'static str, bool>>,
    lifecycle_lock: Mutex<()>,
}

impl ModuleRegistry {
    pub fn new(modules: Vec<&'static dyn crate::core::module::OverloadModule>) -> Self {
        // Check duplicate names.
        let mut seen = HashSet::new();
        for module in &modules {
            if !seen.insert(module.name()) {
                panic!("duplicate module name: {}", module.name());
            }
        }
        let mut statuses = HashMap::new();
        let mut cleanup = HashMap::new();
        for module in &modules {
            statuses.insert(module.name(), ModuleStatus::Disabled);
            cleanup.insert(module.name(), false);
        }
        Self {
            modules,
            statuses: RwLock::new(statuses),
            cleanup_required: RwLock::new(cleanup),
            lifecycle_lock: Mutex::new(()),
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

    fn cleanup_required(&self, name: &str) -> bool {
        self.cleanup_required
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .get(name)
            .copied()
            .unwrap_or(false)
    }

    fn set_cleanup_required(&self, name: &'static str, value: bool) {
        let mut cleanup = self
            .cleanup_required
            .write()
            .unwrap_or_else(|error| error.into_inner());
        cleanup.insert(name, value);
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

    /// Analyze the dependency graph.
    fn analyze(&self) -> (Vec<usize>, Vec<usize>, Vec<usize>) {
        let n = self.modules.len();
        let mut deps: Vec<Vec<usize>> = vec![Vec::new(); n];
        let index: HashMap<&str, usize> = self
            .modules
            .iter()
            .enumerate()
            .map(|(i, m)| (m.name(), i))
            .collect();

        for (i, module) in self.modules.iter().enumerate() {
            for dep in module.dependencies() {
                if let Some(&di) = index.get(dep) {
                    deps[i].push(di);
                }
            }
        }

        // Transitive reachability (Floyd-Warshall).
        let mut reach = vec![vec![false; n]; n];
        for i in 0..n {
            for &d in &deps[i] {
                reach[i][d] = true;
            }
        }
        for k in 0..n {
            for i in 0..n {
                if reach[i][k] {
                    for j in 0..n {
                        if reach[k][j] {
                            reach[i][j] = true;
                        }
                    }
                }
            }
        }

        // Cycle nodes: can reach themselves.
        let mut cyclic: HashSet<usize> = HashSet::new();
        for i in 0..n {
            if reach[i][i] {
                cyclic.insert(i);
            }
        }

        // Affected (cycle + dependents): nodes that can reach a cyclic node.
        let mut affected: HashSet<usize> = HashSet::new();
        for i in 0..n {
            for &c in &cyclic {
                if reach[i][c] || i == c {
                    affected.insert(i);
                    break;
                }
            }
        }
        for &c in &cyclic {
            affected.insert(c);
        }

        let safe_set: HashSet<usize> = (0..n).filter(|i| !affected.contains(i)).collect();

        // Topological order among safe nodes.
        let mut in_deg = vec![0usize; n];
        let mut dependents_safe: Vec<Vec<usize>> = vec![Vec::new(); n];
        for &i in &safe_set {
            for &d in &deps[i] {
                if safe_set.contains(&d) {
                    in_deg[i] += 1;
                    dependents_safe[d].push(i);
                }
            }
        }
        let mut queue: VecDeque<usize> = safe_set
            .iter()
            .filter(|&&i| in_deg[i] == 0)
            .copied()
            .collect();
        let mut safe_order = Vec::new();
        while let Some(node) = queue.pop_front() {
            safe_order.push(node);
            for &dep in &dependents_safe[node] {
                in_deg[dep] = in_deg[dep].saturating_sub(1);
                if in_deg[dep] == 0 {
                    queue.push_back(dep);
                }
            }
        }

        let mut cycle_nodes: Vec<usize> = cyclic.iter().copied().collect();
        cycle_nodes.sort();
        let mut dependent_nodes: Vec<usize> = affected
            .iter()
            .copied()
            .filter(|i| !cyclic.contains(i))
            .collect();
        dependent_nodes.sort();

        (safe_order, cycle_nodes, dependent_nodes)
    }

    fn topological_order(&self) -> Result<Vec<usize>, (Vec<usize>, Vec<usize>, Vec<usize>)> {
        let (safe_order, cycle_nodes, dependent_nodes) = self.analyze();
        if !cycle_nodes.is_empty() {
            return Err((safe_order, cycle_nodes, dependent_nodes));
        }
        Ok(safe_order)
    }

    /// Enables a single module idempotently.
    pub fn enable_module(
        &self,
        api: &OverloadAPI,
        config: &OverloadConfig,
        name: &str,
    ) -> Result<(), String> {
        let _guard = self
            .lifecycle_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.enable_module_inner(api, config, name)
    }

    fn enable_module_inner(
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
            // Cleanup if previously active.
            if self.cleanup_required(name) {
                module.on_disable(api);
                self.set_cleanup_required(module.name(), false);
            }
            self.set_status(module.name(), ModuleStatus::Failed);
            return Err(error);
        }
        if self.status(name) == ModuleStatus::Failed && self.cleanup_required(name) {
            module.on_disable(api);
            self.set_cleanup_required(module.name(), false);
        }
        let outcome = module.on_enable(api, config);
        match outcome {
            Ok(()) => {
                self.set_status(module.name(), ModuleStatus::Enabled);
                self.set_cleanup_required(module.name(), true);
                Ok(())
            }
            Err(error) => {
                module.on_disable(api);
                self.set_status(module.name(), ModuleStatus::Failed);
                self.set_cleanup_required(module.name(), false);
                Err(error)
            }
        }
    }

    /// Disables a single module idempotently, including dependents.
    pub fn disable_module(&self, api: &OverloadAPI, name: &str) -> Result<(), String> {
        let _guard = self
            .lifecycle_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if self.find(name).is_none() {
            return Err(format!("unknown module `{name}`"));
        }
        let mut visited = HashSet::new();
        self.disable_module_inner(api, name, &mut visited)
    }

    fn disable_module_inner(
        &self,
        api: &OverloadAPI,
        name: &str,
        visited: &mut HashSet<&'static str>,
    ) -> Result<(), String> {
        if self.find(name).is_none() {
            return Err(format!("unknown module `{name}`"));
        }
        if visited.contains(name) {
            return Ok(());
        }
        visited.insert(name);
        // Disable dependents first, even if this module is already disabled.
        for dependent in self.dependents_of(name) {
            let _ = self.disable_module_inner(api, dependent, visited);
        }
        if self.status(name) == ModuleStatus::Disabled {
            return Ok(());
        }
        if self.cleanup_required(name) {
            if let Some(module) = self.find(name) {
                module.on_disable(api);
            }
            self.set_cleanup_required(name, false);
        }
        self.set_status(name, ModuleStatus::Disabled);
        Ok(())
    }

    /// Enables every registered module and returns each outcome for logging.
    pub fn enable_all(
        &self,
        api: &OverloadAPI,
        config: &OverloadConfig,
    ) -> Vec<(&'static str, Result<(), String>)> {
        let _guard = self
            .lifecycle_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut results = Vec::with_capacity(self.modules.len());

        let (safe_order, cycle_nodes, dependent_nodes) = self.analyze();

        if !cycle_nodes.is_empty() {
            let cycle_names: Vec<&'static str> = cycle_nodes
                .iter()
                .map(|&i| self.modules[i].name())
                .collect();
            let dep_names: Vec<&'static str> = dependent_nodes
                .iter()
                .map(|&i| self.modules[i].name())
                .collect();
            let cycle_msg = format!("cyclic dependency detected: {}", cycle_names.join(", "));
            let dep_msg = format!("depends on cyclic dependency: {}", dep_names.join(", "));

            // Clean up and mark dependents as Failed first.
            for &i in &dependent_nodes {
                let module = self.modules[i];
                if self.cleanup_required(module.name()) {
                    module.on_disable(api);
                    self.set_cleanup_required(module.name(), false);
                }
                self.set_status(module.name(), ModuleStatus::Failed);
                results.push((module.name(), Err(dep_msg.clone())));
            }
            // Clean up and mark cycle nodes as Failed.
            for &i in &cycle_nodes {
                let module = self.modules[i];
                if self.cleanup_required(module.name()) {
                    module.on_disable(api);
                    self.set_cleanup_required(module.name(), false);
                }
                self.set_status(module.name(), ModuleStatus::Failed);
                results.push((module.name(), Err(cycle_msg.clone())));
            }
        }

        for &index in &safe_order {
            let module = self.modules[index];
            let outcome = self.enable_module_inner(api, config, module.name());
            results.push((module.name(), outcome));
        }

        // Ensure every module appears exactly once in results.
        for module in &self.modules {
            let name = module.name();
            if !results.iter().any(|(result_name, _)| *result_name == name) {
                self.set_status(name, ModuleStatus::Failed);
                self.set_cleanup_required(name, false);
                results.push((name, Err("module was not processed".into())));
            }
        }

        results
    }

    pub fn disable_all(&self, api: &OverloadAPI) {
        let _guard = self
            .lifecycle_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for module in self.modules.iter().rev() {
            let mut visited = HashSet::new();
            let _ = self.disable_module_inner(api, module.name(), &mut visited);
        }
    }

    pub fn tick_all(&self, host: &mut dyn ServerHost, api: &OverloadAPI, config: &OverloadConfig) {
        // Collect enabled modules under the lock, then release it before calling
        // on_tick callbacks to avoid self-deadlock (e.g. AI API reload from on_tick).
        let enabled: Vec<&'static dyn OverloadModule> = {
            let _guard = self
                .lifecycle_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            self.modules
                .iter()
                .copied()
                .filter(|m| self.status(m.name()) == ModuleStatus::Enabled)
                .collect()
        };
        for module in enabled {
            // Re-check status without holding the lock; module may have been disabled.
            if self.status(module.name()) == ModuleStatus::Enabled {
                module.on_tick(host, api, config);
            }
        }
    }

    /// Reloads a single module: disables it (if enabled), then re-enables it.
    pub fn reload_module(
        &self,
        api: &OverloadAPI,
        config: &OverloadConfig,
        name: &str,
    ) -> Result<(), String> {
        let _guard = self
            .lifecycle_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.reload_module_inner(api, config, name)
    }

    /// Reloads only the modules affected by a set of changed config sections,
    /// plus their dependents. Returns outcomes for each reloaded module.
    pub fn reload_affected(
        &self,
        api: &OverloadAPI,
        config: &OverloadConfig,
        affected: &[&'static str],
    ) -> Vec<(&'static str, Result<(), String>)> {
        let _guard = self
            .lifecycle_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.reload_affected_inner(api, config, affected)
    }

    fn reload_affected_inner(
        &self,
        api: &OverloadAPI,
        config: &OverloadConfig,
        affected: &[&'static str],
    ) -> Vec<(&'static str, Result<(), String>)> {
        let mut to_reload: Vec<&'static str> = Vec::new();
        let mut unknown: Vec<&'static str> = Vec::new();
        for name in affected {
            if self.find(name).is_some() {
                if !to_reload.contains(name) {
                    to_reload.push(*name);
                }
            } else {
                unknown.push(*name);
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

        // Remember original states.
        let original_states: HashMap<&'static str, ModuleStatus> =
            to_reload.iter().map(|n| (*n, self.status(n))).collect();

        // Determine topological order for the affected group.
        let full_order = self
            .topological_order()
            .map(|o| o)
            .unwrap_or_else(|(partial, _, _)| partial);
        let group_order: Vec<usize> = full_order
            .into_iter()
            .filter(|&i| to_reload.contains(&self.modules[i].name()))
            .collect();

        let mut results = Vec::new();
        for unknown_name in &unknown {
            results.push((
                *unknown_name,
                Err(format!("unknown module `{unknown_name}`")),
            ));
        }

        // Disable active group in reverse topological order.
        for &index in group_order.iter().rev() {
            let name = self.modules[index].name();
            if original_states.get(name).copied() == Some(ModuleStatus::Enabled)
                && self.cleanup_required(name)
            {
                if let Some(module) = self.find(name) {
                    module.on_disable(api);
                }
                self.set_cleanup_required(name, false);
                self.set_status(name, ModuleStatus::Disabled);
            }
        }

        // Enable originally active group in topological order.
        for &index in &group_order {
            let name = self.modules[index].name();
            if original_states.get(name).copied() != Some(ModuleStatus::Enabled) {
                continue;
            }
            if let Some(error) = self.dependency_error(self.find(name).unwrap()) {
                // disable dependents
                for dependent in self.dependents_of(name) {
                    let mut visited = HashSet::new();
                    let _ = self.disable_module_inner(api, dependent, &mut visited);
                }
                if self.cleanup_required(name) {
                    if let Some(module) = self.find(name) {
                        module.on_disable(api);
                    }
                    self.set_cleanup_required(name, false);
                }
                self.set_status(name, ModuleStatus::Failed);
                results.push((name, Err(error)));
                continue;
            }
            let module = self.find(name).unwrap();
            let outcome = module.on_enable(api, config);
            match outcome {
                Ok(()) => {
                    self.set_status(module.name(), ModuleStatus::Enabled);
                    self.set_cleanup_required(module.name(), true);
                    results.push((name, Ok(())));
                }
                Err(error) => {
                    if self.cleanup_required(name) {
                        if let Some(module) = self.find(name) {
                            module.on_disable(api);
                        }
                        self.set_cleanup_required(name, false);
                    }
                    if let Some(module) = self.find(name) {
                        module.on_disable(api);
                    }
                    self.set_status(name, ModuleStatus::Failed);
                    self.set_cleanup_required(name, false);
                    for dependent in self.dependents_of(name) {
                        let mut visited = HashSet::new();
                        let _ = self.disable_module_inner(api, dependent, &mut visited);
                    }
                    results.push((name, Err(error)));
                }
            }
        }

        results
    }

    fn reload_module_inner(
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
                let mut visited = HashSet::new();
                let _ = self.disable_module_inner(api, dependent, &mut visited);
            }
            if self.cleanup_required(name) {
                if let Some(module) = self.find(name) {
                    module.on_disable(api);
                }
                self.set_cleanup_required(name, false);
            }
            self.set_status(name, ModuleStatus::Failed);
            return Err(error);
        }
        // Disabled modules stay disabled.
        if self.status(name) == ModuleStatus::Disabled {
            return Ok(());
        }

        // If currently active, disable first.
        if self.status(name) == ModuleStatus::Enabled && self.cleanup_required(name) {
            if let Some(module) = self.find(name) {
                module.on_disable(api);
            }
            self.set_cleanup_required(name, false);
        }

        let module = self.find(name).unwrap();
        let outcome = module.on_enable(api, config);
        match outcome {
            Ok(()) => {
                self.set_status(module.name(), ModuleStatus::Enabled);
                self.set_cleanup_required(module.name(), true);
                Ok(())
            }
            Err(error) => {
                if self.cleanup_required(name) {
                    if let Some(module) = self.find(name) {
                        module.on_disable(api);
                    }
                    self.set_cleanup_required(name, false);
                }
                if let Some(module) = self.find(name) {
                    module.on_disable(api);
                }
                self.set_status(name, ModuleStatus::Failed);
                self.set_cleanup_required(name, false);
                for dependent in self.dependents_of(name) {
                    let mut visited = HashSet::new();
                    let _ = self.disable_module_inner(api, dependent, &mut visited);
                }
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
        let _guard = self
            .lifecycle_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let affected: Vec<&'static str> = self
            .modules
            .iter()
            .map(|m| m.name())
            .filter(|name| *name != except)
            .collect();
        let mut results = self.reload_affected_inner(api, config, &affected);
        // Ensure excluded module appears as untouched.
        if !results.iter().any(|(name, _)| *name == except) {
            results.push((except, Ok(())));
        }
        results
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    struct TestModule {
        name: &'static str,
        deps: &'static [&'static str],
        enable_result: AtomicBool,
        enable_calls: AtomicUsize,
        disable_calls: AtomicUsize,
        cleanup_on_disable: AtomicUsize,
        order_log: Option<Arc<Mutex<Vec<&'static str>>>>,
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
                order_log: None,
            }
        }

        fn with_order(
            name: &'static str,
            deps: &'static [&'static str],
            order_log: Arc<Mutex<Vec<&'static str>>>,
        ) -> Self {
            Self {
                name,
                deps,
                enable_result: AtomicBool::new(true),
                enable_calls: AtomicUsize::new(0),
                disable_calls: AtomicUsize::new(0),
                cleanup_on_disable: AtomicUsize::new(0),
                order_log: Some(order_log),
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
        assert!(results
            .iter()
            .any(|(n, r)| (*n == "a" || *n == "b") && r.is_err()));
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

    #[test]
    fn disable_all_with_cycle() {
        let a = Box::leak(Box::new(TestModule::ok("a", &["b"])));
        let b = Box::leak(Box::new(TestModule::ok("b", &["a"])));
        let c = Box::leak(Box::new(TestModule::ok("c", &[])));
        let registry = ModuleRegistry::new(vec![a, b, c]);
        let api = OverloadAPI::new();
        let config = OverloadConfig::default();
        let _ = registry.enable_all(&api, &config);
        registry.disable_all(&api);
        assert_eq!(registry.status("a"), ModuleStatus::Disabled);
        assert_eq!(registry.status("b"), ModuleStatus::Disabled);
        assert_eq!(registry.status("c"), ModuleStatus::Disabled);
    }

    #[test]
    fn disable_all_cleans_up_dependent_of_cycle() {
        let a = Box::leak(Box::new(TestModule::ok("a", &["b"])));
        let b = Box::leak(Box::new(TestModule::ok("b", &["a"])));
        let d = Box::leak(Box::new(TestModule::ok("d", &["a"])));
        let registry = ModuleRegistry::new(vec![a, b, d]);
        let api = OverloadAPI::new();
        let config = OverloadConfig::default();
        let _ = registry.enable_all(&api, &config);
        registry.disable_all(&api);
        assert_eq!(registry.status("d"), ModuleStatus::Disabled);
        assert!(d.disable_calls.load(Ordering::SeqCst) <= 1);
    }

    #[test]
    fn enable_all_cycle_cleans_up_previously_active() {
        let a = Box::leak(Box::new(TestModule::ok("a", &["b"])));
        let b = Box::leak(Box::new(TestModule::ok("b", &["a"])));
        let c = Box::leak(Box::new(TestModule::ok("c", &[])));
        let registry = ModuleRegistry::new(vec![a, b, c]);
        let api = OverloadAPI::new();
        let config = OverloadConfig::default();
        let _ = registry.enable_all(&api, &config);
        assert_eq!(registry.status("c"), ModuleStatus::Enabled);
        let cleanup_before = c.cleanup_on_disable.load(Ordering::SeqCst);
        let _ = registry.enable_all(&api, &config);
        assert_eq!(registry.status("c"), ModuleStatus::Enabled);
        assert_eq!(c.cleanup_on_disable.load(Ordering::SeqCst), cleanup_before);
        assert_eq!(registry.status("a"), ModuleStatus::Failed);
        assert_eq!(registry.status("b"), ModuleStatus::Failed);
    }

    #[test]
    fn disable_order_dependent_before_dependency() {
        let order_log = Arc::new(Mutex::new(Vec::new()));
        let dep = Box::leak(Box::new(TestModule::with_order(
            "dep",
            &[],
            order_log.clone(),
        )));
        let child = Box::leak(Box::new(TestModule::with_order(
            "child",
            &["dep"],
            order_log.clone(),
        )));
        let registry = ModuleRegistry::new(vec![dep, child]);
        let api = OverloadAPI::new();
        let config = OverloadConfig::default();
        registry.enable_all(&api, &config);
        if let Ok(mut log) = order_log.lock() {
            log.clear();
        }
        registry.disable_module(&api, "dep").unwrap();
        assert_eq!(registry.status("child"), ModuleStatus::Disabled);
        assert_eq!(registry.status("dep"), ModuleStatus::Disabled);
        let order = order_log.lock().unwrap().clone();
        let child_pos = order.iter().position(|&n| n == "child");
        let dep_pos = order.iter().position(|&n| n == "dep");
        assert!(child_pos.is_some() && dep_pos.is_some());
        assert!(child_pos.unwrap() < dep_pos.unwrap());
    }

    #[test]
    fn no_double_cleanup_on_cycle() {
        let a = Box::leak(Box::new(TestModule::ok("a", &["b"])));
        let b = Box::leak(Box::new(TestModule::ok("b", &["a"])));
        let registry = ModuleRegistry::new(vec![a, b]);
        let api = OverloadAPI::new();
        let config = OverloadConfig::default();
        let _ = registry.enable_all(&api, &config);
        let a_before = a.disable_calls.load(Ordering::SeqCst);
        let b_before = b.disable_calls.load(Ordering::SeqCst);
        registry.disable_all(&api);
        let a_after = a.disable_calls.load(Ordering::SeqCst);
        let b_after = b.disable_calls.load(Ordering::SeqCst);
        assert!(a_after - a_before <= 1);
        assert!(b_after - b_before <= 1);
    }
}
