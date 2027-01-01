//! Core runtime: loads `config/overload_core/config.toml`, initializes the API, runs the module registry and
//! owns the internal event bus.

use std::sync::{
    Arc, RwLock,
    atomic::{AtomicBool, Ordering},
};

use mod_api::ServerHost;

use crate::{
    api::OverloadAPI,
    core::{
        config::{self, LoadResult, OverloadConfig},
        event_bus::{self, CoreEvent},
        module::ModuleRegistry,
    },
};

pub struct OverloadRuntime {
    api: Arc<OverloadAPI>,
    config: RwLock<OverloadConfig>,
    registry: Arc<ModuleRegistry>,
    audit_subscribed: AtomicBool,
    audit_enabled: Arc<AtomicBool>,
    started: AtomicBool,
}

impl OverloadRuntime {
    pub fn new(
        api: Arc<OverloadAPI>,
        modules: Vec<&'static dyn crate::core::module::OverloadModule>,
    ) -> Self {
        Self {
            api,
            config: RwLock::new(OverloadConfig::default()),
            registry: Arc::new(ModuleRegistry::new(modules)),
            audit_subscribed: AtomicBool::new(false),
            audit_enabled: Arc::new(AtomicBool::new(true)),
            started: AtomicBool::new(false),
        }
    }

    pub fn api(&self) -> &OverloadAPI {
        &self.api
    }

    pub fn api_arc(&self) -> Arc<OverloadAPI> {
        self.api.clone()
    }

    pub fn registry(&self) -> &ModuleRegistry {
        &self.registry
    }

    pub fn config(&self) -> OverloadConfig {
        self.config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Publishes an event on the internal bus (and, through the audit subscriber, to SQLite).
    pub fn publish(&self, event: CoreEvent) {
        self.api.publish(event);
    }

    fn set_config(&self, config: OverloadConfig) {
        *self.config.write().unwrap_or_else(|e| e.into_inner()) = config;
    }

    /// Replaces the live config snapshot after a validated hot reload (`ai_api` PATCH).
    pub fn replace_config(&self, mut config: OverloadConfig) {
        config.security.apply_mode();
        event_bus::set_redact_ip_in_audit(config.security.eff_redact_ip_in_audit());
        crate::modules::ai_api::set_allow_legacy_actions_override(
            config.security.eff_allow_legacy_actions_override(),
        );
        self.audit_enabled
            .store(config.log_events, Ordering::Relaxed);
        self.set_config(config);
    }

    /// Loads the config, opens SQLite, enables modules and announces server start.
    pub fn start(&self, host: &mut dyn ServerHost, dedicated: bool) {
        if self.started.swap(true, Ordering::AcqRel) {
            // Already started; avoid duplicate initialization.
            return;
        }
        let logger = self.api.logger();
        let mut config = match config::load_or_create(host) {
            LoadResult::Loaded { config, warnings } => {
                logger.info(host, "config/overload_core/config.toml loaded");
                for warning in warnings {
                    logger.warn(host, warning);
                }
                config
            }
            LoadResult::Created {
                config,
                write_error,
                warnings,
            } => {
                for warning in warnings {
                    logger.warn(host, warning);
                }
                match write_error {
                    Some(error) => logger.warn(
                        host,
                        format!("config/overload_core/config.toml was not found; using defaults (write failed: {error})"),
                    ),
                    None => logger.info(host, "config/overload_core/config.toml was not found; default config created"),
                }
                config
            }
            LoadResult::Fallback {
                config,
                error,
                warnings,
            } => {
                for warning in warnings {
                    logger.warn(host, warning);
                }
                logger.error(
                    host,
                    format!("{error}; using default configuration, the file was left unchanged"),
                );
                config
            }
        };
        config.security.apply_mode();
        event_bus::set_redact_ip_in_audit(config.security.eff_redact_ip_in_audit());
        crate::modules::ai_api::set_allow_legacy_actions_override(
            config.security.eff_allow_legacy_actions_override(),
        );

        self.audit_enabled
            .store(config.log_events, Ordering::Relaxed);

        match self.api.init_storage(&host.instance_dir()) {
            Ok(db) => logger.info(host, format!("SQLite storage: {}", db.path().display())),
            Err(error) => logger.error(host, format!("SQLite storage unavailable: {error}")),
        }

        if !self.audit_subscribed.swap(true, Ordering::AcqRel) {
            let api = self.api.clone();
            let enabled = self.audit_enabled.clone();
            self.api
                .event_bus()
                .subscribe("sqlite_audit", move |event| {
                    if !enabled.load(Ordering::Relaxed) {
                        return;
                    }
                    if let Some((kind, player, detail)) = event.audit() {
                        if let Ok(db) = api.storage_service() {
                            let _ = db.audit(kind, player.as_deref(), &detail);
                        }
                    }
                });
        }

        for unknown in self.registry.unknown_grant_modules(&config) {
            logger.warn(
                host,
                format!("unknown capability grant module `{unknown}` ignored"),
            );
        }

        self.set_config(config.clone());

        self.api.set_registry(self.registry.clone());

        for (name, outcome) in self.registry.enable_all(&self.api, &config) {
            if let Err(error) = outcome {
                logger.error(host, format!("module `{name}` is unavailable: {error}"));
            }
        }

        self.publish(CoreEvent::ServerStarted { dedicated });
    }

    /// Disables modules and announces shutdown. SQLite stays open until the process exits.
    pub fn stop(&self, host: &mut dyn ServerHost) {
        self.started.store(false, Ordering::Release);
        self.registry.disable_all(&self.api);
        self.publish(CoreEvent::ServerStopping);
        self.api.logger().info(host, "stopped");
    }

    /// Runs the modules' per-tick work (called at `ServerTickEnd`).
    pub fn tick(&self, host: &mut dyn ServerHost) {
        let config = self.config();
        self.registry.tick_all(host, &self.api, &config);
    }
}
