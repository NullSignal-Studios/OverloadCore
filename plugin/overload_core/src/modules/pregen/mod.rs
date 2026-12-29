//! World pre-generation (native replacement for Chunky): spiral chunk traversal with
//! tick budget, auto-pause on low TPS / online players, SQLite persistence and map
//! notification on completion.

use std::sync::{LazyLock, Mutex};

use mod_api::{Command, CommandArgumentValue, CommandSource, Flow,
              RegisterCommandsEvent, RunModCommandEvent, ServerHost};

use crate::{
    api::{OverloadAPI, text::colored},
    core::{config::OverloadConfig, module::OverloadModule},
};

#[derive(Clone, Debug)]
pub struct Task {
    pub shape: String,
    pub radius: i64,
    pub center_cx: i32,
    pub center_cz: i32,
    pub dimension: String,
    pub coords: Vec<(i32, i32)>,
    pub index: usize,
    pub status: String, // running | paused | done | cancelled
    pub chunks_done: u64,
}

#[derive(Clone, Debug)]
struct State {
    config: crate::core::config::PregenConfig,
    task: Option<Task>,
    paused_reason: Option<String>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            config: crate::core::config::PregenConfig::default(),
            task: None,
            paused_reason: None,
        }
    }
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| Mutex::new(State::default()));

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct PregenModule;
impl OverloadModule for PregenModule {
    fn name(&self) -> &'static str { "pregen" }
    fn on_enable(&self, api: &OverloadAPI, config: &OverloadConfig) -> Result<(), String> {
        let mut s = state();
        s.config = config.pregen.clone();
        // restore persisted task
        if let Ok(Some(t)) = api.storage().map(|db| db.pregen_load()).unwrap_or(Ok(None)) {
            let coords = spiral_coords(&t.shape, t.radius, t.center_cx, t.center_cz);
            let total = coords.len();
            let index = (t.index as usize).min(total);
            s.task = Some(Task {
                shape: t.shape,
                radius: t.radius,
                center_cx: t.center_cx,
                center_cz: t.center_cz,
                dimension: t.dimension,
                coords,
                index,
                status: t.status,
                chunks_done: index as u64,
            });
        }
        Ok(())
    }
    fn on_disable(&self, _api: &OverloadAPI) {}
    fn on_tick(&self, host: &mut dyn ServerHost, api: &OverloadAPI, config: &OverloadConfig) {
        let mut s = state();
        s.config = config.pregen.clone();
        let Some(task) = s.task.clone() else { return; };
        if task.status != "running" { return; }

        // auto-pause checks
        let (rate, _mspt) = host.tick_stats();
        let tps = if rate.is_finite() && rate > 0.0 { rate } else { 20.0 };
        let online = api.sessions().all().len();
        if tps < s.config.pause_tps_threshold as f32 {
            if let Some(t) = s.task.as_mut() { t.status = "paused".into(); }
            s.paused_reason = Some(format!("TPS {:.1} < {:.1}", tps, s.config.pause_tps_threshold));
            persist(&s.task);
            return;
        }
        if s.config.pause_if_players_online && online > 0 {
            if let Some(t) = s.task.as_mut() { t.status = "paused".into(); }
            s.paused_reason = Some("players online".into());
            persist(&s.task);
            return;
        }

        let budget = s.config.max_chunks_per_tick.max(1);
        let level = host.level(&task.dimension);
        let mut done_this_tick = 0usize;
        let mut task = s.task.take().unwrap();
        while done_this_tick < budget && task.index < task.coords.len() {
            let (cx, cz) = task.coords[task.index];
            task.index += 1;
            task.chunks_done += 1;
            // force-load chunk handle (may generate)
            if let Some(level) = level.as_ref() {
                let _ = level.chunk_ref(host, [cx, cz]);
                crate::modules::map::notify_chunk(&task.dimension, cx, cz, true);
            }
            done_this_tick += 1;
        }
        if task.index >= task.coords.len() {
            task.status = "done".into();
            api.logger().info(host, &format!("pregen: completed {} chunks", task.coords.len()));
        }
        s.task = Some(task.clone());
        persist(&Some(task));
    }
}

fn persist(task: &Option<Task>) {
    let db = match crate::runtime().and_then(|r| r.api().storage().ok()) { Some(d) => d, None => return };
    match task {
        Some(t) => {
            let _ = db.pregen_save(&t.status, &t.shape, t.radius, t.center_cx, t.center_cz,
                                    &t.dimension, t.index as i64, t.coords.len() as i64);
        }
        None => { let _ = db.pregen_clear(); }
    }
}

pub static PREGEN: PregenModule = PregenModule;

pub fn is_enabled(config: &OverloadConfig) -> bool { config.pregen.enabled }

pub fn spiral_coords(shape: &str, radius: i64, cx: i32, cz: i32) -> Vec<(i32, i32)> {
    let r = radius.max(0) as i32;
    let mut out = Vec::new();
    // spiral: rings from 0..=r
    for ring in 0..=r {
        if ring == 0 {
            if in_shape(shape, 0, 0, r) { out.push((cx, cz)); }
            continue;
        }
        // top row left->right
        for x in -ring..=ring {
            let (dx, dz) = (x, -ring);
            if in_shape(shape, dx, dz, r) { out.push((cx + dx, cz + dz)); }
        }
        // right col top+1..bottom
        for z in (-ring + 1)..=ring {
            let (dx, dz) = (ring, z);
            if in_shape(shape, dx, dz, r) { out.push((cx + dx, cz + dz)); }
        }
        // bottom row right-1..left
        for x in (-ring..ring).rev() {
            let (dx, dz) = (x, ring);
            if in_shape(shape, dx, dz, r) { out.push((cx + dx, cz + dz)); }
        }
        // left col bottom-1..top+1
        for z in (-ring + 1..ring).rev() {
            let (dx, dz) = (-ring, z);
            if in_shape(shape, dx, dz, r) { out.push((cx + dx, cz + dz)); }
        }
    }
    // dedup (ring 0 handled; spiral may duplicate corners? no, ranges are half-open)
    out
}

fn in_shape(shape: &str, dx: i32, dz: i32, r: i32) -> bool {
    let rr = r as i64;
    match shape {
        "circle" => {
            let d2 = (dx as i64) * (dx as i64) + (dz as i64) * (dz as i64);
            d2 <= rr * rr
        }
        _ => dx.abs() <= r && dz.abs() <= r, // square
    }
}

pub fn status_value() -> serde_json::Value {
    let s = state();
    match &s.task {
        Some(t) => serde_json::json!({
            "active": true,
            "status": t.status,
            "shape": t.shape,
            "radius": t.radius,
            "dimension": t.dimension,
            "progress": if t.coords.is_empty() { 0.0 } else { t.index as f64 / t.coords.len() as f64 },
            "done": t.index,
            "total": t.coords.len(),
            "paused_reason": s.paused_reason,
        }),
        None => serde_json::json!({ "active": false }),
    }
}

// --- commands ---
pub fn register_commands(event: &mut RegisterCommandsEvent<'_>) {
    event.commands.push(Command::new("overload pregen start <radius:integer> [shape:word] [dim:word]"));
    event.commands.push(Command::new("overload pregen pause"));
    event.commands.push(Command::new("overload pregen resume"));
    event.commands.push(Command::new("overload pregen cancel"));
    event.commands.push(Command::new("overload pregen status"));
}

pub fn run_mod_command(host: &mut dyn ServerHost, api: &OverloadAPI, event: &mut RunModCommandEvent<'_>) -> Flow {
    let Some(root) = event.command.literals.first() else { return Flow::Continue; };
    if root.to_ascii_lowercase() != "overload" { return Flow::Continue; }
    let second = event.command.literals.get(1).map(|s| s.to_ascii_lowercase()).unwrap_or_default();
    if second != "pregen" { return Flow::Continue; }
    let sub = event.command.literals.get(2).map(|s| s.to_ascii_lowercase()).unwrap_or_default();
    // permission
    let is_console = matches!(event.source, CommandSource::Console { .. });
    if !is_console {
        let uuid = match event.source { CommandSource::Player { player, .. } => player.uuid(), _ => 0 };
        if uuid == 0 || !api.has_permission(uuid, "overload.admin.pregen") {
            let _ = host.commands().feedback(colored("Permission denied: overload.admin.pregen", "red"));
            return Flow::Cancel;
        }
    }
    match sub.as_str() {
        "start" => {
            let radius = match event.command.arguments.iter().find(|a| a.name == "radius") {
                Some(a) => match a.value { CommandArgumentValue::Integer(v) => v as i64, _ => 0 },
                None => 0,
            };
            if radius <= 0 {
                let _ = host.commands().feedback(colored("Usage: /pregen start <radius> [square|circle] [dim]", "red"));
                return Flow::Cancel;
            }
            let shape = event.command.arguments.iter().find(|a| a.name == "shape")
                .and_then(|a| match &a.value { CommandArgumentValue::String(v) => Some(v.clone()), _ => None })
                .unwrap_or_else(|| api.effective_locale(0, &crate::runtime().map(|r| r.config().pregen.shape_default.clone()).unwrap_or_else(|| "square".into())).to_string());
            let shape = if shape == "circle" { "circle" } else { "square" };
            let dim = event.command.arguments.iter().find(|a| a.name == "dim")
                .and_then(|a| match &a.value { CommandArgumentValue::String(v) => Some(v.clone()), _ => None })
                .unwrap_or_else(|| "minecraft:overworld".into());
            let (cx, cz) = (0i32, 0i32); // spawn origin; could resolve from essentials spawn
            let coords = spiral_coords(shape, radius, cx, cz);
            let total = coords.len();
            let mut s = state();
            s.task = Some(Task {
                shape: shape.into(), radius, center_cx: cx, center_cz: cz, dimension: dim,
                coords, index: 0, status: "running".into(), chunks_done: 0,
            });
            drop(s);
            persist_task(api);
            let _ = host.commands().feedback(colored(format!("pregen started: {} chunks", total), "green"));
        }
        "pause" => {
            let mut s = state();
            if let Some(t) = s.task.as_mut() { t.status = "paused".into(); }
            drop(s);
            persist_task(api);
            let _ = host.commands().feedback(colored("pregen paused", "yellow"));
        }
        "resume" => {
            let mut s = state();
            if let Some(t) = s.task.as_mut() { t.status = "running".into(); s.paused_reason = None; }
            drop(s);
            persist_task(api);
            let _ = host.commands().feedback(colored("pregen resumed", "green"));
        }
        "cancel" => {
            let mut s = state();
            s.task = None;
            drop(s);
            if let Ok(db) = api.storage() { let _ = db.pregen_clear(); }
            let _ = host.commands().feedback(colored("pregen cancelled", "yellow"));
        }
        "status" => {
            let s = state();
            match &s.task {
                Some(t) => {
                    let pct = if t.coords.is_empty() { 0.0 } else { t.index as f64 / t.coords.len() as f64 * 100.0 };
                    let msg = format!("pregen: {} {}/{} ({:.1}%)", t.status, t.index, t.coords.len(), pct);
                    let _ = host.commands().feedback(colored(msg, "aqua"));
                }
                None => { let _ = host.commands().feedback(colored("no active pregen task", "gray")); }
            }
        }
        _ => {
            let _ = host.commands().feedback(colored("Usage: /overload pregen start|pause|resume|cancel|status", "red"));
        }
    }
    Flow::Cancel
}

fn persist_task(api: &OverloadAPI) {
    let s = state();
    if let Some(t) = &s.task {
        if let Ok(db) = api.storage() {
            let _ = db.pregen_save(&t.status, &t.shape, t.radius, t.center_cx, t.center_cz,
                                    &t.dimension, t.index as i64, t.coords.len() as i64);
        }
    } else {
        if let Ok(db) = api.storage() { let _ = db.pregen_clear(); }
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

// --- tests ---
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spiral_square_count() {
        // radius 1 square = 3x3 = 9
        let c = spiral_coords("square", 1, 0, 0);
        assert_eq!(c.len(), 9);
    }

    #[test]
    fn spiral_circle_count() {
        let c = spiral_coords("circle", 1, 0, 0);
        // center + 4 orthogonal = 5 (corners excluded)
        assert_eq!(c.len(), 5);
    }

    #[test]
    fn spiral_radius_0() {
        let c = spiral_coords("square", 0, 5, 7);
        assert_eq!(c, vec![(5, 7)]);
    }

    #[test]
    fn spiral_no_duplicates() {
        let c = spiral_coords("square", 3, 0, 0);
        let mut s = std::collections::HashSet::new();
        for p in &c { assert!(s.insert(*p), "dup {:?}", p); }
    }

    #[test]
    fn in_shape_square() {
        assert!(in_shape("square", 2, 2, 2));
        assert!(!in_shape("square", 3, 0, 2));
    }

    #[test]
    fn in_shape_circle() {
        // corner (1,1) with radius 1 is outside the circle
        assert!(!in_shape("circle", 1, 1, 1));
        assert!(in_shape("circle", 1, 0, 1));
        assert!(in_shape("circle", 0, 0, 1));
    }
}

