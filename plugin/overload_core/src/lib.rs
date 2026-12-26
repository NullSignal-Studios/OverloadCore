//! OverloadCore — modular server core for Horizon Server 26.4.1.
//!
//! This file is the only `impl Hooks` in the crate: Horizon hooks are routed into the core
//! runtime (`src/core/`) and the modules under `src/modules/` (`auth`, `antibot`, `antigrief`).

#![allow(dead_code)]
mod api;
mod core;
mod modules;

use std::sync::{Arc, OnceLock};

use mod_api::{
    Hooks, ServerHost, ServerStartedEvent, ServerStoppingEvent, ServerTickEvent, ServerTickPhase,
};

use crate::{api::OverloadAPI, core::module::OverloadModule, core::runtime::OverloadRuntime};

static RUNTIME: OnceLock<OverloadRuntime> = OnceLock::new();

fn runtime() -> Option<&'static OverloadRuntime> {
    RUNTIME.get()
}

fn init_runtime() -> &'static OverloadRuntime {
    RUNTIME.get_or_init(|| {
        let modules: Vec<&'static dyn OverloadModule> = vec![
            &crate::modules::auth::AUTH,
            &crate::modules::antibot::ANTIBOT,
            &crate::modules::antigrief::ANTIGRIEF,
        ];
        OverloadRuntime::new(Arc::new(OverloadAPI::new()), modules)
    })
}

#[derive(Default)]
struct OverloadCore;

#[mod_api::horizon_mod]
impl Hooks for OverloadCore {
    fn server_started(&self, host: &mut dyn ServerHost, event: &mut ServerStartedEvent) {
        init_runtime().start(host, event.dedicated);
    }

    fn server_stopping(&self, host: &mut dyn ServerHost, _: &mut ServerStoppingEvent) {
        if let Some(runtime) = runtime() {
            runtime.stop(host);
        }
    }

    fn server_tick(&self, host: &mut dyn ServerHost, event: &mut ServerTickEvent<'_>) {
        if !matches!(event.phase, ServerTickPhase::ServerTickEnd { .. }) {
            return;
        }
        if let Some(runtime) = runtime() {
            runtime.tick(host);
        }
    }
}
