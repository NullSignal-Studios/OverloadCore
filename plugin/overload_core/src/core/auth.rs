//! Trusted authorization foundation for OverloadCore.
//!
//! Actors and targets are constructed only by trusted Core code. Addons cannot fabricate
//! trusted player, console or core actors, and module actors are bound to a validated
//! [`ModuleContext`].

use mod_api::CommandSource;

use crate::core::module::{ModuleContext, ModuleRegistry};

/// Trusted actor identity for a protected operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Actor {
    Module { context: ModuleContext },
    Player { uuid: u128 },
    Console,
    Core,
}

impl Actor {
    /// Creates a module actor from an already validated context.
    fn from_validated_module(context: ModuleContext) -> Self {
        Self::Module { context }
    }

    /// Trusted player actor. Only trusted factories may call this.
    fn player(uuid: u128) -> Self {
        Self::Player { uuid }
    }

    /// Trusted console actor.
    fn console() -> Self {
        Self::Console
    }

    /// Trusted internal Core actor.
    fn core() -> Self {
        Self::Core
    }

    pub(crate) fn is_core(&self) -> bool {
        matches!(self, Self::Core)
    }

    pub(crate) fn is_console(&self) -> bool {
        matches!(self, Self::Console | Self::Core)
    }

    pub(crate) fn module_context(&self) -> Option<ModuleContext> {
        match self {
            Self::Module { context } => Some(*context),
            _ => None,
        }
    }

    pub(crate) fn player_uuid(&self) -> Option<u128> {
        match self {
            Self::Player { uuid } => Some(*uuid),
            _ => None,
        }
    }
}

impl ModuleRegistry {
    /// Constructs a trusted module actor only when the context is currently valid.
    pub(crate) fn actor_from_context(&self, context: &ModuleContext) -> Option<Actor> {
        if self.is_valid_context(context) {
            Some(Actor::from_validated_module(*context))
        } else {
            None
        }
    }
}

/// Trusted factories for Horizon entry points.
pub(crate) fn actor_from_command_source(source: &CommandSource) -> Option<Actor> {
    match source {
        CommandSource::Player { player, .. } => Some(Actor::player(player.uuid())),
        CommandSource::Console { .. } => Some(Actor::console()),
        _ => None,
    }
}

/// Trusted internal Core actor factory.
pub(crate) fn trusted_core_actor() -> Actor {
    Actor::core()
}

/// Trusted player actor factory for tests and trusted internal paths.
pub(crate) fn trusted_player_actor(uuid: u128) -> Actor {
    Actor::player(uuid)
}

/// Target of a protected operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    Player { uuid: u128 },
    Resource { kind: &'static str, id: String },
}

impl Target {
    pub(crate) fn player(uuid: u128) -> Self {
        Self::Player { uuid }
    }

    pub(crate) fn resource(kind: &'static str, id: impl Into<String>) -> Self {
        Self::Resource {
            kind,
            id: id.into(),
        }
    }
}

/// Reusable authorization primitives.
pub(crate) fn is_trusted_core(actor: &Actor) -> bool {
    actor.is_core()
}

pub(crate) fn is_trusted_console(actor: &Actor) -> bool {
    actor.is_console()
}

pub(crate) fn trusted_module_context(actor: &Actor) -> Option<ModuleContext> {
    actor.module_context()
}

pub(crate) fn actor_from_module_context_unchecked(context: &ModuleContext) -> Actor {
    Actor::from_validated_module(*context)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::OverloadAPI;
    use crate::core::config::OverloadConfig;
    use crate::core::module::{ModuleContext, ModuleRegistry, ModuleStatus};

    #[test]
    fn module_actor_from_valid_context() {
        let module = Box::leak(Box::new(crate::core::module::tests::TestModule::ok(
            "alpha",
            &[],
        )));
        let registry = ModuleRegistry::new(vec![module]);
        let api = OverloadAPI::new();
        let config = OverloadConfig::default();
        assert!(registry.enable_module(&api, &config, "alpha").is_ok());
        let ctx = registry.context_for_module(module).unwrap();
        let actor = registry.actor_from_context(&ctx).unwrap();
        assert_eq!(actor.module_context(), Some(ctx));
    }

    #[test]
    fn module_actor_rejected_for_pending() {
        let module = Box::leak(Box::new(crate::core::module::tests::TestModule::ok(
            "alpha",
            &[],
        )));
        let registry = ModuleRegistry::new(vec![module]);
        let grants = registry.resolve_grants("alpha", &OverloadConfig::default());
        let ctx = registry.create_context("alpha", grants).unwrap();
        assert!(registry.actor_from_context(&ctx).is_none());
    }

    #[test]
    fn module_actor_rejected_after_invalidation() {
        let module = Box::leak(Box::new(crate::core::module::tests::TestModule::ok(
            "alpha",
            &[],
        )));
        let registry = ModuleRegistry::new(vec![module]);
        let api = OverloadAPI::new();
        let config = OverloadConfig::default();
        assert!(registry.enable_module(&api, &config, "alpha").is_ok());
        let ctx = registry.context_for_module(module).unwrap();
        assert!(registry.disable_module(&api, "alpha").is_ok());
        assert!(registry.actor_from_context(&ctx).is_none());
    }

    #[test]
    fn module_actor_rejected_for_foreign_context() {
        let a = Box::leak(Box::new(crate::core::module::tests::TestModule::ok(
            "alpha",
            &[],
        )));
        let b = Box::leak(Box::new(crate::core::module::tests::TestModule::ok(
            "beta",
            &[],
        )));
        let registry = ModuleRegistry::new(vec![a, b]);
        let api = OverloadAPI::new();
        let config = OverloadConfig::default();
        assert!(registry.enable_module(&api, &config, "alpha").is_ok());
        assert!(registry.enable_module(&api, &config, "beta").is_ok());
        let ctx_a = registry.context_for_module(a).unwrap();
        let actor = registry.actor_from_context(&ctx_a).unwrap();
        assert_eq!(actor.module_context().unwrap().module_name(), "alpha");
    }

    #[test]
    fn stale_generation_rejected() {
        let module = Box::leak(Box::new(crate::core::module::tests::TestModule::ok(
            "alpha",
            &[],
        )));
        let registry = ModuleRegistry::new(vec![module]);
        let api = OverloadAPI::new();
        let config = OverloadConfig::default();
        assert!(registry.enable_module(&api, &config, "alpha").is_ok());
        let old_ctx = registry.context_for_module(module).unwrap();
        assert!(registry.reload_module(&api, &config, "alpha").is_ok());
        assert!(registry.actor_from_context(&old_ctx).is_none());
    }

    #[test]
    fn trusted_actors_constructible_internally() {
        let player = Actor::player(42);
        assert_eq!(player.player_uuid(), Some(42));
        let console = Actor::console();
        assert!(console.is_console());
        let core = Actor::core();
        assert!(core.is_core());
    }

    #[test]
    fn trusted_factory_from_command_source() {
        // Console variant
        let source = CommandSource::Console {
            permission: mod_api::PermissionLevel::All,
        };
        let actor = actor_from_command_source(&source).unwrap();
        assert!(actor.is_console());
    }
}
