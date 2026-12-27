//! Permission cache and wildcard evaluation for the `perms` module.
//!
//! The effective node set of a player is computed from SQLite on a cache miss and cached by
//! `(uuid, node)` until a permission mutation calls [`PermissionService::invalidate`].

use std::{
    collections::{HashMap, HashSet},
    sync::Mutex,
};

use crate::api::{Database, PermGroup};

#[derive(Default)]
struct PermissionCache {
    nodes: HashMap<(u128, String), bool>,
    prefixes: HashMap<u128, Option<String>>,
    primary_groups: HashMap<u128, Option<String>>,
    bootstrap_admins: Vec<String>,
}

/// Shared in-memory cache for `OverloadAPI::has_permission` / `get_prefix`.
#[derive(Default)]
pub struct PermissionService {
    cache: Mutex<PermissionCache>,
}

impl PermissionService {
    pub fn new() -> Self {
        Self::default()
    }

    /// Applies the config's `bootstrap_admins` list (nicknames, case-insensitive) and clears the
    /// cache. Bootstrap admins pass every permission check.
    pub fn configure(&self, bootstrap_admins: &[String]) {
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.bootstrap_admins = bootstrap_admins
            .iter()
            .map(|name| name.trim().to_ascii_lowercase())
            .filter(|name| !name.is_empty())
            .collect();
        cache.nodes.clear();
        cache.prefixes.clear();
        cache.primary_groups.clear();
    }

    /// Clears cached decisions after a permission mutation.
    pub fn invalidate(&self) {
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.nodes.clear();
        cache.prefixes.clear();
        cache.primary_groups.clear();
    }

    pub fn is_bootstrap_admin(&self, name: &str) -> bool {
        let name = name.trim().to_ascii_lowercase();
        if name.is_empty() {
            return false;
        }
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .bootstrap_admins
            .iter()
            .any(|admin| admin == &name)
    }

    pub(crate) fn cached_permission(&self, player: u128, node: &str) -> Option<bool> {
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .nodes
            .get(&(player, node.to_owned()))
            .copied()
    }

    pub(crate) fn store_permission(&self, player: u128, node: String, value: bool) {
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .nodes
            .insert((player, node), value);
    }

    pub(crate) fn cached_prefix(&self, player: u128) -> Option<Option<String>> {
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .prefixes
            .get(&player)
            .cloned()
    }

    pub(crate) fn store_prefix(&self, player: u128, value: Option<String>) {
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .prefixes
            .insert(player, value);
    }

    pub(crate) fn cached_primary_group(&self, player: u128) -> Option<Option<String>> {
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .primary_groups
            .get(&player)
            .cloned()
    }

    pub(crate) fn store_primary_group(&self, player: u128, value: Option<String>) {
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .primary_groups
            .insert(player, value);
    }
}

/// One parsed node: a leading `-` always denies, otherwise `allowed` decides.
fn split_node(raw: &str, allowed: bool) -> Option<(&str, bool)> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    if let Some(denied) = raw.strip_prefix('-') {
        let denied = denied.trim();
        (!denied.is_empty()).then_some((denied, false))
    } else {
        Some((raw, allowed))
    }
}

/// Matches exact nodes and trailing wildcards (`*`, `overload.*`, `overload.essentials.*`).
pub(crate) fn node_matches(pattern: &str, node: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    if let Some(prefix) = pattern.strip_suffix(".*") {
        return node == prefix
            || node
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with('.'));
    }
    pattern == node
}

/// Collects the groups that apply to `uuid`: the implicit `default` group, directly assigned
/// groups and their `inherit_from` parents. Returns them in deterministic order and skips cycles.
fn effective_groups(db: &Database, uuid: u128) -> Vec<PermGroup> {
    let Ok(groups) = db.perm_groups() else {
        return Vec::new();
    };
    let by_name: HashMap<String, &PermGroup> = groups
        .iter()
        .map(|group| (group.name.to_ascii_lowercase(), group))
        .collect();
    let mut roots = vec!["default".to_owned()];
    if let Ok(user_groups) = db.perm_user_groups(uuid) {
        for group in user_groups {
            roots.push(group.name.to_ascii_lowercase());
        }
    }
    let mut visited = HashSet::new();
    let mut queue = roots;
    let mut out = Vec::new();
    while let Some(name) = queue.pop() {
        let key = name.to_ascii_lowercase();
        if !visited.insert(key.clone()) {
            continue;
        }
        let Some(group) = by_name.get(&key) else {
            continue;
        };
        out.push((*group).clone());
        for parent in &group.inherit_from {
            queue.push(parent.to_ascii_lowercase());
        }
    }
    out
}

/// Evaluates `node` for `uuid` from SQLite. Higher group weight wins; user nodes beat group
/// nodes; a deny wins a tie at the same priority.
pub(crate) fn evaluate_permission(db: &Database, uuid: u128, node: &str) -> bool {
    let groups = effective_groups(db, uuid);
    // rank = (is_user, priority, is_deny); larger wins.
    let mut best: Option<(u8, i64, u8)> = None;
    let mut consider = |raw_node: &str, allowed: bool, rank_base: (u8, i64)| {
        let Some((pattern, effective_allowed)) = split_node(raw_node, allowed) else {
            return;
        };
        if !node_matches(pattern, node) {
            return;
        }
        let rank = (rank_base.0, rank_base.1, if effective_allowed { 0 } else { 1 });
        if best.is_none_or(|current| rank > current) {
            best = Some(rank);
        }
    };
    for group in &groups {
        if let Ok(nodes) = db.perm_group_nodes(group.id) {
            for entry in nodes {
                consider(&entry.node, entry.allowed, (0, group.weight));
            }
        }
    }
    if let Ok(nodes) = db.perm_user_nodes(uuid) {
        for entry in nodes {
            consider(&entry.node, entry.allowed, (1, 0));
        }
    }
    best.is_some_and(|(_, _, deny)| deny == 0)
}

/// Returns the prefix of the highest-weight effective group that has a non-empty prefix.
pub(crate) fn evaluate_prefix(db: &Database, uuid: u128) -> Option<String> {
    let mut best: Option<(i64, i64, String)> = None;
    for group in effective_groups(db, uuid) {
        let Some(prefix) = group
            .prefix
            .as_deref()
            .map(str::trim)
            .filter(|prefix| !prefix.is_empty())
        else {
            continue;
        };
        let better = match &best {
            None => true,
            Some((weight, id, _)) => {
                group.weight > *weight || (group.weight == *weight && group.id < *id)
            }
        };
        if better {
            best = Some((group.weight, group.id, prefix.to_owned()));
        }
    }
    best.map(|(_, _, prefix)| prefix)
}

/// Returns the highest-weight effective group's name (the implicit `default` group is always
/// present, so this is `Some` whenever the database is readable).
pub(crate) fn evaluate_primary_group(db: &Database, uuid: u128) -> Option<String> {
    let mut best: Option<(i64, i64, String)> = None;
    for group in effective_groups(db, uuid) {
        let name = group.name.trim();
        if name.is_empty() {
            continue;
        }
        let better = match &best {
            None => true,
            Some((weight, id, _)) => {
                group.weight > *weight || (group.weight == *weight && group.id < *id)
            }
        };
        if better {
            best = Some((group.weight, group.id, name.to_owned()));
        }
    }
    best.map(|(_, _, name)| name)
}
