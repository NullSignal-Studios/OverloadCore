//! Lightweight 2D world map: renders 16x16 surface tiles from loaded chunks only (no chunk
//! forcing), stores them in SQLite `map_tiles`, maintains a dirty queue fed by block changes and
//! player chunk transitions, and exposes an extensible overlay API (markers/regions) for future
//! clans, nations and claims plus `ai_api` read endpoints.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    sync::{
        LazyLock, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use mod_api::{
    BlockChangedByEvent, Command, CommandArgumentValue, CommandInvocation, CommandSource, Flow,
    Heightmap, HostBlockStates, LevelHost, RegisterCommandsEvent, RunModCommandEvent, ServerHost,
    Text, TextHover,
    text::{TextClick, TextStyle},
};
use serde_json::{Value, json};

// SectionData/SavedChunkState are not publicly named; use Debug formatting and type inference.

mod web;

use crate::{
    api::{
        MapMarker, MapRegion, OverloadAPI,
        storage::MapTileRow,
        text::{colored, plain},
        uuid_key,
    },
    core::{
        config::{MapConfig, OverloadConfig},
        module::OverloadModule,
    },
};

pub const PERM_MAP_USE: &str = "overload.map.use";
pub const PERM_MAP_PRIVACY: &str = "overload.map.privacy";
pub const PERM_MAP_ADMIN: &str = "overload.map.admin";

const STANDARD_DIMENSIONS: [&str; 3] = [
    "minecraft:overworld",
    "minecraft:the_nether",
    "minecraft:the_end",
];
const MAX_DIRTY_QUEUE: usize = 4096;

/// Compute hillshade factor from central-difference slope with 4 neighbours (N/S/E/W).
/// Uses slope magnitude plus a NW-light directional term, so opposite slopes never cancel
/// out to a flat value. 1-3 block differences give a readable ~8-17% modulation.
/// Returns a factor in [0.78, 1.18]. Pure function for testing.
pub fn hillshade_factor(_height: i32, north: i32, south: i32, west: i32, east: i32) -> f32 {
    // Central-difference gradient in blocks per block.
    let gx = (east - west) as f32 * 0.5;
    let gz = (south - north) as f32 * 0.5;
    let slope = (gx * gx + gz * gz).sqrt();
    if slope < 0.01 {
        return 1.0;
    }
    // Projection of the slope onto the NW light direction (-1..1), normalized; combined with
    // slope magnitude so perpendicular slopes still get a subtle shading instead of flat.
    let dir = ((gx + gz) / (slope * std::f32::consts::SQRT_2)).clamp(-1.0, 1.0);
    // More readable modulation for 1-3 block slopes (15-30%), without acid/overexposure.
    let mag = (slope * 0.12).min(0.30);
    (1.0 + mag * (0.80 * dir + 0.15)).clamp(0.68, 1.22)
}

/// Ambient-occlusion-ish darkening for a pixel surrounded by higher terrain (within the
/// 3x3 neighbourhood). `heights` is the 16x16 tile height array. Returns 0.78..1.0.
pub fn ambient_occlusion(heights: &[i16], x: i32, z: i32) -> f32 {
    if heights.len() < 256 || x < 0 || x > 15 || z < 0 || z > 15 {
        return 1.0;
    }
    let idx = (x + z * 16) as usize;
    let self_h = i32::from(heights[idx]);
    let mut higher = 0u32;
    let mut total = 0u32;
    for dz in -1i32..=1 {
        for dx in -1i32..=1 {
            if dx == 0 && dz == 0 {
                continue;
            }
            let nx = x + dx;
            let nz = z + dz;
            if nx < 0 || nx > 15 || nz < 0 || nz > 15 {
                continue;
            }
            total += 1;
            let nh = i32::from(heights[(nx + nz * 16) as usize]);
            if nh > self_h {
                higher += 1;
            }
        }
    }
    if total == 0 {
        return 1.0;
    }
    let ratio = higher as f32 / total as f32;
    (1.0 - ratio * 0.22).clamp(0.78, 1.0)
}

/// Deterministic per-block micro-variation factor (0.94..1.06) used to break flat spots on
/// land (grass/forest/snow) without acid colours.
pub fn surface_micro_variation(wx: i32, wz: i32) -> f32 {
    let mut h: u32 = 0x9e3779b9;
    h ^= wx as u32;
    h = h.wrapping_mul(0x85ebca6b);
    h ^= wz as u32;
    h = h.wrapping_mul(0xc2b2ae35);
    h ^= h >> 16;
    let t = (h & 0xffff) as f32 / 65535.0;
    0.94 + t * 0.12
}

/// Depth-dependent water colour: a clean blue ramp, independent of the pale lavender water
/// map colour (shallow clear light blue -> deep saturated navy). depth <= 0 returns unchanged.
pub fn water_color(rgba: [u8; 4], depth: i32) -> [u8; 4] {
    if depth <= 0 {
        return rgba;
    }
    let t = ((depth.clamp(1, 24) - 1) as f32 / 23.0).clamp(0.0, 1.0);
    let u = t.powf(0.85);
    // Clean blue ramp: shallow clear light blue -> deep saturated navy.
    let water_r = 100.0 + (12.0 - 100.0) * u; // 100 -> 12
    let water_g = 170.0 + (40.0 - 170.0) * u; // 170 -> 40
    let water_b = 235.0 + (105.0 - 235.0) * u; // 235 -> 105
    // Detect if the base colour is a water MapColor (r≈g, b significantly higher).
    let is_water_base =
        rgba[0].abs_diff(rgba[1]) < 20 && i32::from(rgba[2]) > i32::from(rgba[0]) + 40;
    if is_water_base {
        // Pure water surface: replace entirely with the clean blue ramp.
        [
            water_r.round().clamp(0.0, 255.0) as u8,
            water_g.round().clamp(0.0, 255.0) as u8,
            water_b.round().clamp(0.0, 255.0) as u8,
            rgba[3],
        ]
    } else {
        // Underwater structure: blend structure colour with water. Shallow water keeps a
        // faint silhouette (more structure visible), deep water strongly mutes it. Very
        // bright blocks (sea lanterns) get an extra neon cap so they never read as surface.
        let base_lum = (f32::from(rgba[0]) + f32::from(rgba[1]) + f32::from(rgba[2])) / 3.0;
        let neon_cap = if base_lum > 180.0 { 0.5 } else { 1.0 };
        // structure_weight: 0.40 at depth 1 -> 0.03 at depth 24, scaled by neon_cap.
        let structure_weight = (0.40 - 0.37 * u).max(0.03) * neon_cap;
        let water_weight = 1.0 - structure_weight;
        [
            (f32::from(rgba[0]) * structure_weight + water_r * water_weight)
                .round()
                .clamp(0.0, 255.0) as u8,
            (f32::from(rgba[1]) * structure_weight + water_g * water_weight)
                .round()
                .clamp(0.0, 255.0) as u8,
            (f32::from(rgba[2]) * structure_weight + water_b * water_weight)
                .round()
                .clamp(0.0, 255.0) as u8,
            rgba[3],
        ]
    }
}

/// Biome tint for vegetation blocks (grass/leaves/foliage). Falls back to neutral when
/// the biome is unknown (e.g. unloaded chunk), so rendering never panics or turns black.
pub fn biome_grass_tint(biome: Option<&str>) -> (f32, f32, f32) {
    let Some(biome) = biome else {
        return (1.0, 1.0, 1.0);
    };
    let b = biome.to_lowercase();
    if b.contains("dark_forest") {
        (0.62, 0.85, 0.55)
    } else if b.contains("taiga") || b.contains("spruce") {
        (0.80, 0.95, 0.88)
    } else if b.contains("swamp") || b.contains("mangrove") {
        (0.72, 0.80, 0.55)
    } else if b.contains("savanna") {
        (1.05, 0.95, 0.55)
    } else if b.contains("jungle") {
        (0.70, 0.95, 0.60)
    } else if b.contains("desert") {
        (0.95, 0.90, 0.75)
    } else if b.contains("meadow") {
        (1.02, 1.0, 0.92)
    } else {
        (0.96, 0.99, 0.96)
    }
}

/// Biome tint for water (swamp/mangrove water is brownish; ocean water keeps clean blue).
pub fn biome_water_tint(biome: Option<&str>) -> (f32, f32, f32) {
    let Some(biome) = biome else {
        return (1.0, 1.0, 1.0);
    };
    let b = biome.to_lowercase();
    if b.contains("swamp") || b.contains("mangrove") {
        (0.82, 0.86, 0.78)
    } else {
        (1.0, 1.0, 1.0)
    }
}

/// Calm natural palette per block name (multiplicative RGB, alpha preserved):
/// tones down acid lettuce grass/foliage, warms sand, neutralises stone/snow and
/// shifts lavender ice toward pale ice-blue.
pub fn material_palette(name: &str, rgba: [u8; 4]) -> [u8; 4] {
    if name.is_empty() {
        return rgba;
    }
    let (r, g, b) = if name.contains("leaves") || name.contains("foliage") {
        // Forest/leaves: markedly darker and denser green than grass.
        (0.55f32, 0.64, 0.60)
    } else if name.contains("grass") {
        // Grass/meadows: lighter, softer green.
        (0.90, 0.84, 0.88)
    } else if name.contains("sand") {
        // Warm beige, not acid yellow.
        (0.90, 0.86, 0.76)
    } else if name.contains("stone") || name.contains("rock") || name.contains("cobble") {
        (0.95, 0.96, 0.98)
    } else if name.contains("snow") {
        (0.98, 0.99, 1.0)
    } else if name.contains("ice") {
        (0.78, 0.93, 0.98)
    } else {
        (1.0, 1.0, 1.0)
    };
    let desat = if name.contains("leaves") || name.contains("foliage") {
        0.22
    } else if name.contains("grass") {
        0.12
    } else {
        0.0
    };
    let r_out = f32::from(rgba[0]) * r;
    let g_out = f32::from(rgba[1]) * g;
    let b_out = f32::from(rgba[2]) * b;
    let gray = (r_out + g_out + b_out) / 3.0;
    [
        (r_out * (1.0 - desat) + gray * desat)
            .round()
            .clamp(0.0, 255.0) as u8,
        (g_out * (1.0 - desat) + gray * desat)
            .round()
            .clamp(0.0, 255.0) as u8,
        (b_out * (1.0 - desat) + gray * desat)
            .round()
            .clamp(0.0, 255.0) as u8,
        rgba[3],
    ]
}

/// Explicit base colours for blocks whose Horizon `map_color` is `None` (color_id == 0).
/// These used to fall through to the neutral grey `[128, 128, 128, 255]` fallback, which
/// washed out snow, ice, leaves, dirt, sand, gravel, terracotta, stone variants, etc.
/// Names are matched case-insensitively as substrings, most specific first.
pub fn named_block_color(name: &str) -> Option<[u8; 4]> {
    let n = name.to_ascii_lowercase();
    if n.is_empty() {
        return None;
    }
    // Snow & ice family (most specific first).
    if n.contains("powder_snow") {
        return Some([230, 235, 245, 255]);
    }
    if n.contains("blue_ice") {
        return Some([100, 150, 210, 255]);
    }
    if n.contains("packed_ice") {
        return Some([120, 170, 220, 255]);
    }
    if n.contains("frosted_ice") {
        return Some([160, 200, 235, 255]);
    }
    if n.contains("ice") {
        return Some([140, 190, 230, 255]);
    }
    if n.contains("snow_block") {
        return Some([240, 240, 245, 255]);
    }
    if n.contains("snow") {
        return Some([250, 250, 250, 255]);
    }
    // Leaves / vegetation.
    if n.contains("spruce_leaves") || n.contains("spruce_leaf") {
        return Some([30, 50, 30, 255]);
    }
    if n.contains("leaves") || n.contains("foliage") {
        return Some([60, 120, 40, 255]);
    }
    // Dirt / soil.
    if n.contains("podzol") {
        return Some([110, 80, 55, 255]);
    }
    if n.contains("coarse_dirt") {
        return Some([100, 70, 50, 255]);
    }
    if n.contains("rooted_dirt") {
        return Some([90, 65, 45, 255]);
    }
    if n.contains("mud") {
        return Some([60, 50, 45, 255]);
    }
    if n.contains("mycelium") {
        return Some([120, 100, 120, 255]);
    }
    if n.contains("farmland") || n.contains("dirt_path") || n.contains("grass_path") {
        return Some([120, 90, 60, 255]);
    }
    if n.contains("dirt") {
        return Some([110, 80, 55, 255]);
    }
    // Sand.
    if n.contains("red_sand") {
        return Some([190, 110, 60, 255]);
    }
    if n.contains("sand") {
        return Some([230, 220, 180, 255]);
    }
    // Gravel.
    if n.contains("gravel") {
        return Some([130, 130, 130, 255]);
    }
    // Terracotta.
    if n.contains("terracotta") {
        return Some([150, 90, 70, 255]);
    }
    // Stone / rock variants.
    if n.contains("deepslate") {
        return Some([60, 60, 65, 255]);
    }
    if n.contains("blackstone") {
        return Some([40, 40, 45, 255]);
    }
    if n.contains("netherrack") {
        return Some([110, 50, 50, 255]);
    }
    if n.contains("end_stone") {
        return Some([220, 220, 170, 255]);
    }
    if n.contains("obsidian") {
        return Some([30, 20, 40, 255]);
    }
    if n.contains("basalt") {
        return Some([50, 50, 55, 255]);
    }
    if n.contains("andesite") {
        return Some([130, 130, 130, 255]);
    }
    if n.contains("diorite") {
        return Some([200, 200, 200, 255]);
    }
    if n.contains("granite") {
        return Some([150, 100, 90, 255]);
    }
    if n.contains("tuff") {
        return Some([100, 100, 95, 255]);
    }
    if n.contains("calcite") {
        return Some([230, 230, 225, 255]);
    }
    if n.contains("dripstone") {
        return Some([130, 100, 80, 255]);
    }
    if n.contains("amethyst") {
        return Some([140, 100, 180, 255]);
    }
    if n.contains("glowstone") {
        return Some([240, 190, 100, 255]);
    }
    if n.contains("sea_lantern") || n.contains("sea lantern") {
        return Some([180, 220, 220, 255]);
    }
    if n.contains("prismarine") {
        return Some([90, 160, 140, 255]);
    }
    if n.contains("dark_prismarine") {
        return Some([40, 90, 70, 255]);
    }
    // Nether.
    if n.contains("soul_sand") || n.contains("soul_soil") {
        return Some([80, 60, 50, 255]);
    }
    if n.contains("nether_bricks") || n.contains("red_nether_bricks") {
        return Some([60, 30, 30, 255]);
    }
    if n.contains("quartz") {
        return Some([230, 225, 220, 255]);
    }
    if n.contains("purpur") {
        return Some([170, 120, 170, 255]);
    }
    // Misc.
    if n.contains("clay") {
        return Some([150, 160, 170, 255]);
    }
    if n.contains("moss") {
        return Some([80, 120, 60, 255]);
    }
    if n.contains("bricks") {
        return Some([120, 70, 60, 255]);
    }
    None
}

/// Thread-safe tally of block names that still fall through to the neutral grey fallback,
/// so we can see at a glance which colours are still missing. Logged once when a backfill
/// finishes (no per-tile spam).
static UNKNOWN_COLOR_STATS: LazyLock<Mutex<HashMap<String, u64>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static UNKNOWN_COLOR_STATS_LOGGED: AtomicBool = AtomicBool::new(false);

fn record_unknown_color(name: &str) {
    let key = if name.is_empty() {
        "<empty>".to_owned()
    } else {
        name.to_owned()
    };
    if let Ok(mut m) = UNKNOWN_COLOR_STATS.lock() {
        *m.entry(key).or_insert(0) += 1;
    }
}

pub fn top_unknown_colors(limit: usize) -> Vec<(String, u64)> {
    let Ok(m) = UNKNOWN_COLOR_STATS.lock() else {
        return Vec::new();
    };
    let mut v: Vec<(String, u64)> = m.iter().map(|(k, v)| (k.clone(), *v)).collect();
    v.sort_by(|a, b| b.1.cmp(&a.1));
    v.truncate(limit);
    v
}

pub fn log_unknown_colors_once(host: &mut dyn ServerHost, api: &OverloadAPI) {
    if UNKNOWN_COLOR_STATS_LOGGED.swap(true, Ordering::SeqCst) {
        return;
    }
    let top = top_unknown_colors(15);
    if top.is_empty() {
        return;
    }
    api.logger().info(
        host,
        &format!("Map unknown-color fallback (top 15): {:?}", top),
    );
}

/// Coastline accent factor: land pixels next to water are slightly darkened, shallow water
/// pixels next to land are slightly brightened, so the shoreline reads at a glance.
pub fn coastline_accent(
    is_water: bool,
    depth: i32,
    adjacent_water: bool,
    adjacent_land: bool,
) -> f32 {
    if is_water {
        if adjacent_land && depth <= 3 {
            1.08
        } else {
            1.0
        }
    } else if adjacent_water {
        // Crisp 1-block coastline contour on the land side.
        0.68
    } else {
        1.0
    }
}

/// Edge heights of the 4 neighbouring chunks, cached from rendered tiles for seamless shading.
#[derive(Clone, Copy, Default)]
struct NeighborEdges {
    /// x=15 column of chunk (cx-1, cz), indexed by z.
    west: Option<[i16; 16]>,
    /// x=0 column of chunk (cx+1, cz), indexed by z.
    east: Option<[i16; 16]>,
    /// z=15 row of chunk (cx, cz-1), indexed by x.
    north: Option<[i16; 16]>,
    /// z=0 row of chunk (cx, cz+1), indexed by x.
    south: Option<[i16; 16]>,
}

fn edge_column(heights: &[i16], x: usize) -> Option<[i16; 16]> {
    if heights.len() < 256 || x >= 16 {
        return None;
    }
    let mut out = [0i16; 16];
    for (z, slot) in out.iter_mut().enumerate() {
        *slot = heights[x + z * 16];
    }
    Some(out)
}

fn edge_row(heights: &[i16], z: usize) -> Option<[i16; 16]> {
    if heights.len() < 256 || z >= 16 {
        return None;
    }
    let mut out = [0i16; 16];
    out.copy_from_slice(&heights[z * 16..z * 16 + 16]);
    Some(out)
}

fn load_neighbor_edges(api: &OverloadAPI, dim: &str, cx: i32, cz: i32) -> NeighborEdges {
    let Ok(db) = api.storage_service() else {
        return NeighborEdges::default();
    };
    let read = |ncx: i32, ncz: i32| -> Option<Vec<i16>> {
        db.map_tile(dim, ncx, ncz)
            .ok()
            .flatten()
            .map(|tile| tile.heights)
    };
    NeighborEdges {
        west: read(cx - 1, cz).and_then(|h| edge_column(&h, 15)),
        east: read(cx + 1, cz).and_then(|h| edge_column(&h, 0)),
        north: read(cx, cz - 1).and_then(|h| edge_row(&h, 15)),
        south: read(cx, cz + 1).and_then(|h| edge_row(&h, 0)),
    }
}

/// Resolves N/S/E/W neighbour heights for `(x, z)` inside a 16x16 tile, using adjacent-tile
/// edges at chunk borders and falling back to the tile's own edge height when a neighbour
/// chunk has not been rendered yet (no seam highlight).
fn neighbor_heights_at(
    heights: &[i16],
    edges: &NeighborEdges,
    x: i32,
    z: i32,
) -> (i32, i32, i32, i32) {
    let self_h = heights[(x + z * 16) as usize];
    let north = if z > 0 {
        i32::from(heights[(x + (z - 1) * 16) as usize])
    } else {
        i32::from(edges.north.map(|e| e[x as usize]).unwrap_or(self_h))
    };
    let south = if z < 15 {
        i32::from(heights[(x + (z + 1) * 16) as usize])
    } else {
        i32::from(edges.south.map(|e| e[x as usize]).unwrap_or(self_h))
    };
    let west = if x > 0 {
        i32::from(heights[((x - 1) + z * 16) as usize])
    } else {
        i32::from(edges.west.map(|e| e[z as usize]).unwrap_or(self_h))
    };
    let east = if x < 15 {
        i32::from(heights[(x + 1 + z * 16) as usize])
    } else {
        i32::from(edges.east.map(|e| e[z as usize]).unwrap_or(self_h))
    };
    (north, south, west, east)
}

/// Builds backfill chunk positions for `radius`, ordered from the centre `(0, 0)` outwards
/// (smallest squared distance first), so the spawn area is rendered first.
pub fn backfill_positions(radius: i32) -> Vec<(i32, i32)> {
    let mut positions = Vec::with_capacity(((2 * radius + 1).max(0) as usize).pow(2));
    for cx in -radius..=radius {
        for cz in -radius..=radius {
            positions.push((cx, cz));
        }
    }
    positions.sort_by_key(|&(cx, cz)| (cx * cx + cz * cz, cz, cx));
    positions
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// Deterministic ETag for a tile window: changes only when a tile inside the window changes
/// (cx, cz, version, updated_at). Unrelated tiles elsewhere do not affect it.
pub(crate) fn tiles_window_etag(dim: &str, rows: &[MapTileRow]) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &byte in dim.as_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    let mut feed = |bytes: &[u8]| {
        hash ^= fnv1a64(bytes);
        hash = hash.wrapping_mul(0x100000001b3);
    };
    feed(&(rows.len() as u64).to_le_bytes());
    for row in rows {
        feed(&row.cx.to_le_bytes());
        feed(&row.cz.to_le_bytes());
        feed(&row.version.to_le_bytes());
        feed(&row.updated_at.to_le_bytes());
    }
    format!("{hash:016x}")
}

/// Compact binary tile payload for `/api/tiles?format=bin`:
/// magic `OVMT`, u32 tile count, then per tile: i32 cx, i32 cz, i64 version, 1024 bytes RGBA.
/// Heights are omitted (relief is baked into `colors` on the backend).
pub(crate) fn encode_tiles_binary(rows: &[MapTileRow]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + rows.len() * 1040);
    out.extend_from_slice(b"OVMT");
    out.extend_from_slice(&(rows.len() as u32).to_le_bytes());
    for row in rows {
        out.extend_from_slice(&row.cx.to_le_bytes());
        out.extend_from_slice(&row.cz.to_le_bytes());
        out.extend_from_slice(&row.version.to_le_bytes());
        let mut colors = [0u8; 1024];
        let len = row.colors.len().min(1024);
        colors[..len].copy_from_slice(&row.colors[..len]);
        out.extend_from_slice(&colors);
    }
    out
}

/// Render pipeline version stored on every base and LOD tile. Bump to invalidate old renders;
/// base tiles with `render_version < RENDER_VERSION` are re-rendered by backfill even without `force`.
pub const RENDER_VERSION: i64 = 10;
/// Maximum LOD pyramid level stored in `map_lod_tiles` (z1=2x2 chunks .. z5=32x32 chunks,
/// i.e. 512x512 blocks per tile at z5).
pub const MAX_LOD_LEVEL: i32 = 5;

/// Compresses a 16x16 RGBA tile (1024 bytes) into a compact container:
/// first byte mode `0` = raw 1024 bytes, mode `1` = pixel RLE runs (`[count u8][rgba 4]`).
pub fn compress_tile_rgba(rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(1025);
    if rgba.len() != 1024 {
        out.push(0);
        out.extend_from_slice(rgba);
        return out;
    }
    let mut rle = Vec::with_capacity(1024);
    let mut i = 0usize;
    while i < 256 {
        let base = i * 4;
        let mut run = 1usize;
        while i + run < 256
            && run < 255
            && rgba[base..base + 4] == rgba[(i + run) * 4..(i + run) * 4 + 4]
        {
            run += 1;
        }
        rle.push(run as u8);
        rle.extend_from_slice(&rgba[base..base + 4]);
        i += run;
    }
    if rle.len() < rgba.len() {
        out.push(1);
        out.extend_from_slice(&rle);
    } else {
        out.push(0);
        out.extend_from_slice(rgba);
    }
    out
}

/// Decompresses a container produced by `compress_tile_rgba` back into 1024 RGBA bytes.
pub fn decompress_tile_rgba(data: &[u8]) -> Option<Vec<u8>> {
    let (mode, body) = data.split_first()?;
    match *mode {
        0 => {
            if body.len() < 1024 {
                None
            } else {
                Some(body[..1024].to_vec())
            }
        }
        1 => {
            let mut out = Vec::with_capacity(1024);
            let mut i = 0usize;
            while i + 5 <= body.len() && out.len() < 1024 {
                let count = body[i] as usize;
                if count == 0 {
                    return None;
                }
                let px = &body[i + 1..i + 5];
                for _ in 0..count {
                    if out.len() + 4 > 1024 {
                        break;
                    }
                    out.extend_from_slice(px);
                }
                i += 5;
            }
            if out.len() == 1024 { Some(out) } else { None }
        }
        _ => None,
    }
}

/// Water classification used by LOD aggregation: blue-dominant pixels (clean blue water ramp,
/// ice included) vs land.
pub fn is_water_pixel(rgba: [u8; 4]) -> bool {
    if rgba[3] == 0 {
        return false;
    }
    let r = i32::from(rgba[0]);
    let g = i32::from(rgba[1]);
    let b = i32::from(rgba[2]);
    b > r + 45 && b > g + 40
}

fn pick_medoid(samples: &[[u8; 4]], count: usize) -> [u8; 4] {
    let mut sum_r = 0u32;
    let mut sum_g = 0u32;
    let mut sum_b = 0u32;
    let mut sum_a = 0u32;
    for sample in samples.iter().take(count) {
        let a = u32::from(sample[3]);
        sum_r += u32::from(sample[0]) * a;
        sum_g += u32::from(sample[1]) * a;
        sum_b += u32::from(sample[2]) * a;
        sum_a += a;
    }
    if sum_a == 0 {
        return samples[0];
    }
    let inv = 1.0 / sum_a as f32;
    let avg_r = sum_r as f32 * inv;
    let avg_g = sum_g as f32 * inv;
    let avg_b = sum_b as f32 * inv;
    let mut best = samples[0];
    let mut best_d = f32::MAX;
    for sample in samples.iter().take(count) {
        let dr = f32::from(sample[0]) - avg_r;
        let dg = f32::from(sample[1]) - avg_g;
        let db = f32::from(sample[2]) - avg_b;
        let dist = dr * dr + dg * dg + db * db;
        if dist < best_d {
            best_d = dist;
            best = *sample;
        }
    }
    best
}

/// Builds a 16x16 LOD tile of `level` from four children at `level - 1` (order: top-left,
/// top-right, bottom-left, bottom-right; each 1024 RGBA). Requires all four children so every
/// stored LOD tile is fully opaque (`alpha = 255`), never blending with the fallback level.
///
/// Aggregation depends on the level:
/// - `z0` base render is untouched, `z1` uses a contrast-preserving medoid (real child colour
///   closest to the average) to keep forest/trail/small-river microtexture;
/// - `z2..z5` use a smoothed dominant-class aggregation: samples are split into water and land,
///   the dominant class wins (ties keep water so rivers/coasts survive) and only colours of that
///   class are averaged. Isolated stone/bottom pixels in the ocean therefore disappear instead
///   of creating grey-purple ripple, while continents, coasts and rivers stay crisp.
pub fn build_lod_tile(children: [Option<Vec<u8>>; 4], level: i32) -> Option<Vec<u8>> {
    if children
        .iter()
        .any(|child| child.as_ref().map(|v| v.len() < 1024).unwrap_or(true))
    {
        return None;
    }
    let mut out = vec![0u8; 1024];
    for py in 0..16usize {
        for px in 0..16usize {
            let ci = (if px >= 8 { 1 } else { 0 }) + (if py >= 8 { 2 } else { 0 });
            let Some(child) = children[ci].as_ref() else {
                continue;
            };
            let sx = (px % 8) * 2;
            let sy = (py % 8) * 2;
            let mut samples = [[0u8; 4]; 4];
            let mut count = 0usize;
            for dy in 0..2usize {
                for dx in 0..2usize {
                    let o = ((sx + dx) + (sy + dy) * 16) * 4;
                    let a = child[o + 3];
                    if a == 0 || count >= samples.len() {
                        continue;
                    }
                    samples[count] = [child[o], child[o + 1], child[o + 2], a];
                    count += 1;
                }
            }
            let o = (px + py * 16) * 4;
            if count == 0 {
                continue;
            }
            let chosen = if level <= 1 {
                pick_medoid(&samples, count)
            } else {
                let mut water = 0usize;
                let mut land = 0usize;
                for sample in samples.iter().take(count) {
                    if is_water_pixel(*sample) {
                        water += 1;
                    } else {
                        land += 1;
                    }
                }
                // Dominant class wins; a tie keeps water so narrow rivers/coasts stay crisp.
                let choose_water = water >= land && water > 0;
                let mut sum_r = 0u32;
                let mut sum_g = 0u32;
                let mut sum_b = 0u32;
                let mut sum_a = 0u32;
                for sample in samples.iter().take(count) {
                    if is_water_pixel(*sample) != choose_water {
                        continue;
                    }
                    let a = u32::from(sample[3]);
                    sum_r += u32::from(sample[0]) * a;
                    sum_g += u32::from(sample[1]) * a;
                    sum_b += u32::from(sample[2]) * a;
                    sum_a += a;
                }
                if sum_a == 0 {
                    pick_medoid(&samples, count)
                } else {
                    [
                        ((sum_r + sum_a / 2) / sum_a).min(255) as u8,
                        ((sum_g + sum_a / 2) / sum_a).min(255) as u8,
                        ((sum_b + sum_a / 2) / sum_a).min(255) as u8,
                        255,
                    ]
                }
            };
            out[o] = chosen[0];
            out[o + 1] = chosen[1];
            out[o + 2] = chosen[2];
            out[o + 3] = 255;
        }
    }
    Some(out)
}

/// Deterministic ETag for a LOD base window or LOD batch: based on `(dim, z, x, y, version,
/// updated_at)` of the tiles present, so unchanged windows return 304 while background
/// backfill rewrites tiles elsewhere.
pub(crate) fn lod_window_etag_entries(
    dim: &str,
    z: i32,
    entries: &[(i32, i32, i64, i64)],
) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    let mut feed = |bytes: &[u8]| {
        hash ^= fnv1a64(bytes);
        hash = hash.wrapping_mul(0x100000001b3);
    };
    feed(dim.as_bytes());
    feed(&z.to_le_bytes());
    feed(&(entries.len() as u64).to_le_bytes());
    for &(x, y, version, updated_at) in entries {
        feed(&x.to_le_bytes());
        feed(&y.to_le_bytes());
        feed(&version.to_le_bytes());
        feed(&updated_at.to_le_bytes());
    }
    format!("{hash:016x}")
}

/// Encodes a batch of LOD tiles (z>=1 compressed containers or z=0 raw colors) as binary:
/// magic `OVW2`, u8 z, u32 count, then per tile: i32 x, i32 y, i64 version, u32 data_len, data.
pub(crate) fn encode_lod_batch(z: i32, tiles: &[(i32, i32, i64, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + tiles.len() * 1056);
    out.extend_from_slice(b"OVW2");
    out.push(z as u8);
    out.extend_from_slice(&(tiles.len() as u32).to_le_bytes());
    for (x, y, version, data) in tiles {
        out.extend_from_slice(&x.to_le_bytes());
        out.extend_from_slice(&y.to_le_bytes());
        out.extend_from_slice(&version.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(data);
    }
    out
}

#[derive(Clone, Debug)]
struct MapPlayerSnapshot {
    uuid: u128,
    name: String,
    dim: String,
    x: f64,
    y: f64,
    z: f64,
    authenticated: bool,
}

#[derive(Clone, Debug)]
struct BackfillTask {
    dim: String,
    positions: Vec<(i32, i32)>,
    cursor: usize,
    // read_id -> (cx, cz, ticks_waited)
    pending: std::collections::HashMap<u64, (i32, i32, u32)>,
    // force-load pending positions: (cx, cz, ticks_waited)
    pending_force: Vec<(i32, i32, u32)>,
    force: bool,
    force_load: bool,
    radius: i32,
    scanned: u64,
    loaded: u64,
    rendered: u64,
    skipped: u64,
    errors: u64,
    paused: bool,
    pause_reason: Option<String>,
    done: bool,
}

struct MapState {
    config: MapConfig,
    tables_ready: bool,
    dirty: VecDeque<(String, i32, i32)>,
    dirty_set: HashSet<(String, i32, i32)>,
    next_render: Instant,
    known_chunks: HashMap<u128, (String, i32, i32)>,
    players: Vec<MapPlayerSnapshot>,
    hidden_players: HashSet<u128>,
    known_warp_ids: HashSet<String>,
    dimensions: Vec<String>,
    backfill: Option<BackfillTask>,
    /// Dirty LOD pyramid tiles: (dim, z, x, y), processed incrementally in `on_tick`.
    lod_dirty: VecDeque<(String, i32, i32, i32)>,
    lod_dirty_set: HashSet<(String, i32, i32, i32)>,
}

impl Default for MapState {
    fn default() -> Self {
        Self {
            config: MapConfig::default(),
            tables_ready: false,
            dirty: VecDeque::new(),
            dirty_set: HashSet::new(),
            next_render: Instant::now(),
            known_chunks: HashMap::new(),
            players: Vec::new(),
            hidden_players: HashSet::new(),
            known_warp_ids: HashSet::new(),
            dimensions: Vec::new(),
            backfill: None,
            lod_dirty: VecDeque::new(),
            lod_dirty_set: HashSet::new(),
        }
    }
}

static STATE: LazyLock<Mutex<MapState>> = LazyLock::new(|| Mutex::new(MapState::default()));

fn state() -> MutexGuard<'static, MapState> {
    STATE.lock().unwrap_or_else(|error| error.into_inner())
}

pub fn is_enabled() -> bool {
    state().config.enabled
}

fn red(message: impl Into<String>) -> Text {
    colored(message, "red")
}

fn green(message: impl Into<String>) -> Text {
    colored(message, "green")
}

fn yellow(message: impl Into<String>) -> Text {
    colored(message, "yellow")
}

fn render_interval(config: &MapConfig) -> Duration {
    Duration::from_millis(config.render_interval_ms.clamp(100, 60_000))
}

// --- dirty queue and overlays --------------------------------------------------------------

fn mark_dirty_with_priority(dim: &str, cx: i32, cz: i32, front: bool) {
    let mut state = state();
    if !state.config.enabled || !state.tables_ready {
        return;
    }
    let key = (dim.to_owned(), cx, cz);
    if front {
        if state.dirty_set.contains(&key) {
            state.dirty.retain(|existing| existing != &key);
        }
        state.dirty.push_front(key.clone());
        state.dirty_set.insert(key);
        if state.dirty.len() > MAX_DIRTY_QUEUE {
            if let Some(oldest) = state.dirty.pop_back() {
                state.dirty_set.remove(&oldest);
            }
        }
        return;
    }
    if state.dirty_set.insert(key.clone()) {
        state.dirty.push_back(key);
        if state.dirty.len() > MAX_DIRTY_QUEUE {
            if let Some(oldest) = state.dirty.pop_front() {
                state.dirty_set.remove(&oldest);
            }
        }
    }
}

fn mark_dirty(dim: &str, cx: i32, cz: i32) {
    mark_dirty_with_priority(dim, cx, cz, false);
}

/// Public hook for other modules (e.g. `pregen`) to enqueue a freshly generated chunk.
pub fn notify_chunk(dim: &str, cx: i32, cz: i32, priority: bool) {
    mark_dirty_with_priority(dim, cx, cz, priority);
}

// --- LOD pyramid dirty queue ---------------------------------------------------------------

fn mark_lod_dirty(dim: &str, z: i32, x: i32, y: i32) {
    if !(1..=MAX_LOD_LEVEL).contains(&z) {
        return;
    }
    let mut st = state();
    if !st.tables_ready {
        return;
    }
    let key = (dim.to_owned(), z, x, y);
    if st.lod_dirty_set.insert(key.clone()) {
        st.lod_dirty.push_back(key);
    }
}

/// Marks the level-1 parent of a freshly rendered base chunk dirty (and chains upward as
/// parents are rebuilt).
fn mark_base_lod_dirty(dim: &str, cx: i32, cz: i32) {
    if dim.is_empty() {
        return;
    }
    mark_lod_dirty(dim, 1, cx.div_euclid(2), cz.div_euclid(2));
}

/// Seeds the LOD dirty queue from all existing base tiles (call on enable).
fn seed_lod_dirty(api: &OverloadAPI) -> usize {
    let Ok(db) = api.storage_service() else {
        return 0;
    };
    let parents = db.map_base_parents(1).unwrap_or_default();
    let mut st = state();
    let mut added = 0usize;
    for (dim, x, y) in parents {
        let key = (dim, 1, x, y);
        if st.lod_dirty_set.insert(key.clone()) {
            st.lod_dirty.push_back(key);
            added += 1;
        }
    }
    added
}

/// Incrementally rebuilds LOD pyramid tiles from their children (budget per tick).
fn process_lod(host: &mut dyn ServerHost, api: &OverloadAPI) {
    const LOD_BUDGET: usize = 24;
    let mut jobs = Vec::new();
    {
        let mut st = state();
        for _ in 0..LOD_BUDGET {
            let Some(key) = st.lod_dirty.pop_front() else {
                break;
            };
            st.lod_dirty_set.remove(&key);
            jobs.push(key);
        }
    }
    if jobs.is_empty() {
        return;
    }
    let Ok(db) = api.storage_service() else {
        return;
    };
    for (dim, z, x, y) in jobs {
        let child = |dx: i32, dy: i32| -> Option<Vec<u8>> {
            let cxx = x * 2 + dx;
            let cyy = y * 2 + dy;
            if z <= 1 {
                db.map_tile(&dim, cxx, cyy)
                    .ok()
                    .flatten()
                    .map(|row| row.colors)
            } else {
                db.map_lod_tile(&dim, z - 1, cxx, cyy)
                    .ok()
                    .flatten()
                    .and_then(|row| decompress_tile_rgba(&row.colors))
            }
        };
        let children = [child(0, 0), child(1, 0), child(0, 1), child(1, 1)];
        if let Some(colors) = build_lod_tile(children, z) {
            let compressed = compress_tile_rgba(&colors);
            match db.map_lod_upsert_tile(&dim, z, x, y, &compressed, RENDER_VERSION) {
                Ok(_) => {
                    if z < MAX_LOD_LEVEL {
                        mark_lod_dirty(&dim, z + 1, x.div_euclid(2), y.div_euclid(2));
                    }
                }
                Err(error) => api.logger().warn(
                    host,
                    format!("map: LOD upsert {dim} z{z} ({x},{y}): {error}"),
                ),
            }
        }
    }
}

/// Builds a missing (or stale) LOD tile from its children on demand (used by web requests so
/// the first low-zoom view is populated without waiting for the full background pyramid).
fn ensure_lod_tile(
    db: &crate::api::storage::Database,
    dim: &str,
    z: i32,
    x: i32,
    y: i32,
) -> Option<()> {
    if !(1..=MAX_LOD_LEVEL).contains(&z) {
        return None;
    }
    if let Ok(Some(row)) = db.map_lod_tile(dim, z, x, y) {
        if row.render_version >= RENDER_VERSION {
            return Some(());
        }
    }
    let coords = [(0, 0), (1, 0), (0, 1), (1, 1)];
    let mut children: [Option<Vec<u8>>; 4] = [None, None, None, None];
    if z == 1 {
        for (i, (dx, dy)) in coords.iter().enumerate() {
            children[i] = db
                .map_tile(dim, x * 2 + dx, y * 2 + dy)
                .ok()
                .flatten()
                .map(|row| row.colors);
        }
    } else {
        for (i, (dx, dy)) in coords.iter().enumerate() {
            let cxx = x * 2 + dx;
            let cyy = y * 2 + dy;
            if ensure_lod_tile(db, dim, z - 1, cxx, cyy).is_none() {
                continue;
            }
            children[i] = db
                .map_lod_tile(dim, z - 1, cxx, cyy)
                .ok()
                .flatten()
                .and_then(|row| decompress_tile_rgba(&row.colors));
        }
    }
    let colors = build_lod_tile(children, z)?;
    let compressed = compress_tile_rgba(&colors);
    db.map_lod_upsert_tile(dim, z, x, y, &compressed, RENDER_VERSION)
        .ok()
        .map(|_| ())
}

/// Marks the chunk containing a block changed by any cause (existing `block_changed_by` hook).
/// Player edits are prioritised so the map reflects them on the next render pass.
pub fn on_block_changed(
    api: &OverloadAPI,
    _level: &dyn LevelHost,
    event: &mut BlockChangedByEvent<'_>,
) {
    let _ = api;
    if !is_enabled() {
        return;
    }
    let dim = event.dimension.key().id().to_owned();
    let cx = event.pos.x.div_euclid(16);
    let cz = event.pos.z.div_euclid(16);
    let priority = !matches!(
        event.cause,
        mod_api::BlockChangeCause::Natural | mod_api::BlockChangeCause::Unknown
    );
    mark_dirty_with_priority(&dim, cx, cz, priority);
}

fn remove_auto_overlays(api: &OverloadAPI) {
    api.remove_map_marker_unchecked("spawn");
    let stale: Vec<String> = {
        let mut state = state();
        let stale = state.known_warp_ids.drain().collect();
        stale
    };
    for id in stale {
        api.remove_map_marker_unchecked(&id);
    }
}

/// Publishes the `essentials` spawn (layer `system`) and all warps (layer `warps`) as map
/// markers, updating/removing them as `/setspawn`, `/setwarp` and `/delwarp` change the DB.
pub fn sync_essential_overlays(api: &OverloadAPI) {
    if !is_enabled() {
        return;
    }
    let Ok(db) = api.storage_service() else {
        return;
    };
    match db.essentials_spawn().ok().flatten() {
        Some(position) => api.register_map_marker_unchecked(MapMarker {
            id: "spawn".into(),
            layer: "system".into(),
            dim: position.dimension.clone(),
            x: position.x,
            y: position.y,
            z: position.z,
            label: "Спавн".into(),
            color: "#FFB300".into(),
            icon: "spawn".into(),
        }),
        None => {
            api.remove_map_marker_unchecked("spawn");
        }
    }
    let warps = db.essentials_warps().unwrap_or_default();
    let current: HashSet<String> = warps
        .iter()
        .map(|warp| format!("warp:{}", warp.name))
        .collect();
    for warp in warps {
        let id = format!("warp:{}", warp.name);
        api.register_map_marker_unchecked(MapMarker {
            id,
            layer: "warps".into(),
            dim: warp.position.dimension.clone(),
            x: warp.position.x,
            y: warp.position.y,
            z: warp.position.z,
            label: warp.name.clone(),
            color: "#38BDF8".into(),
            icon: "warp".into(),
        });
    }
    let stale: Vec<String> = {
        let mut state = state();
        let stale = state
            .known_warp_ids
            .difference(&current)
            .cloned()
            .collect::<Vec<_>>();
        state.known_warp_ids = current;
        stale
    };
    for id in stale {
        api.remove_map_marker_unchecked(&id);
    }
}

// --- tile rendering ------------------------------------------------------------------------

/// Renders one loaded chunk into 16x16 RGBA colors (index `x + z * 16`, 4 bytes each) and the
/// surface height (`y` of the top solid block per column). Unloaded chunks return `None` and are
/// never forced to load.
fn render_chunk(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    dim: &str,
    cx: i32,
    cz: i32,
) -> Option<(Vec<u8>, Vec<i16>)> {
    let level = host.level(dim)?;
    let chunk = level.chunk_ref(host, [cx, cz])?;
    if !chunk.loaded(host) {
        return None;
    }
    let heightmap = chunk.heightmap(host, Heightmap::WorldSurface)?;
    if heightmap.len() < 256 {
        return None;
    }
    let block_states = host.block_states();
    let mut heights = vec![0i16; 256];
    let mut colors = vec![0u8; 256 * 4];
    let base_x = cx.saturating_mul(16);
    let base_z = cz.saturating_mul(16);
    // Biome tint is queried per column from the loaded level (safe fallback: no tint).
    let level_biome_at =
        |wx: i32, wz: i32, y: i32| -> Option<String> { level.biome_at(host, [wx, y, wz]) };
    // Pre-compute water depth per column for gradient.
    // Robust detection: water may be the top block (WorldSurface) or sit above a solid floor.
    let mut water_depth = vec![0i32; 256];
    let mut water_surface_y = vec![0i32; 256];
    for z in 0..16i32 {
        for x in 0..16i32 {
            let idx = (x + z * 16) as usize;
            let top_y = i32::from(heightmap[idx]) - 1;
            let wx = base_x + x;
            let wz = base_z + z;
            let top_state = level.block_state(host, [wx, top_y, wz]);
            let mut is_water = top_state
                .and_then(|s| host.block_state_string(s))
                .map(|s| s.starts_with("minecraft:water"))
                .unwrap_or(false);
            let mut surface = top_y;
            let mut floor = top_y;
            if is_water {
                // Scan down to find the (non-water) floor.
                let mut found_floor = false;
                for y in (top_y.saturating_sub(48)..top_y).rev() {
                    let Some(bs) = level.block_state(host, [wx, y, wz]) else {
                        continue;
                    };
                    if block_states.is_air(bs).unwrap_or(false) {
                        continue;
                    }
                    let name = host.block_state_string(bs).unwrap_or_default();
                    if name.starts_with("minecraft:water") {
                        continue;
                    }
                    floor = y;
                    found_floor = true;
                    break;
                }
                if !found_floor {
                    floor = top_y.saturating_sub(1).max(0);
                }
            } else {
                // Top is probably a solid floor: scan upward for a water surface.
                for y in (top_y + 1)..=(top_y + 16) {
                    let Some(bs) = level.block_state(host, [wx, y, wz]) else {
                        continue;
                    };
                    if block_states.is_air(bs).unwrap_or(false) {
                        continue;
                    }
                    let name = host.block_state_string(bs).unwrap_or_default();
                    if name.starts_with("minecraft:water") {
                        is_water = true;
                        surface = y;
                        floor = top_y;
                        break;
                    }
                }
            }
            if is_water {
                water_depth[idx] = (surface - floor).max(1);
                water_surface_y[idx] = surface;
            }
        }
    }
    for z in 0..16i32 {
        for x in 0..16i32 {
            let idx = (x + z * 16) as usize;
            let top_y = i32::from(heightmap[idx]) - 1;
            let wx = base_x + x;
            let wz = base_z + z;
            let mut chosen: Option<(i32, u8, Option<[u8; 4]>)> = None;
            let mut fallback: Option<(i32, u8, Option<[u8; 4]>)> = None;
            let lowest = top_y - 24;
            for y in (lowest..=top_y).rev() {
                let Some(block_state) = level.block_state(host, [wx, y, wz]) else {
                    continue;
                };
                if block_states.is_air(block_state).unwrap_or(false) {
                    continue;
                }
                let name = level
                    .block_state(host, [wx, y, wz])
                    .and_then(|s| host.block_state_string(s))
                    .unwrap_or_default();
                let color_id = block_states.map_color(block_state).unwrap_or(0);
                // Transparent surface blocks (ice / frosted ice / water) must be treated
                // as the visible top of the column instead of being skipped, otherwise the
                // renderer falls through to the river/lake bed below them.
                let is_surface = name.contains("ice")
                    || name.contains("water")
                    || name.contains("frosted_ice")
                    || name.contains("snow");
                // Unknown block ids (no map color) get a safe neutral fallback instead of
                // being skipped all the way down to the stone/bedrock floor.
                let unknown = color_id == 0;
                let override_rgba = if unknown {
                    if let Some(rgba) = named_block_color(&name) {
                        Some(rgba)
                    } else {
                        record_unknown_color(&name);
                        Some([128u8, 128, 128, 255])
                    }
                } else {
                    None
                };
                if is_surface || unknown {
                    if chosen.is_none() {
                        chosen = Some((y, color_id, override_rgba));
                    }
                    break;
                }
                if color_id == 0 {
                    continue;
                }
                if block_states.is_solid_render(block_state).unwrap_or(false) {
                    chosen = Some((y, color_id, None));
                    break;
                }
                if fallback.is_none() {
                    fallback = Some((y, color_id, None));
                }
            }
            if let Some((y, color_id, override_rgba)) = chosen.or(fallback) {
                heights[idx] = y.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
                let mut rgba = if let Some(rgba) = override_rgba {
                    rgba
                } else {
                    let packed = (color_id.min(63) << 2) | 2;
                    block_states.map_color_rgba(packed).unwrap_or([0, 0, 0, 0])
                };
                // Calm natural palette per block type (grass/leaves/sand/stone/snow/ice).
                let name = level
                    .block_state(host, [wx, y, wz])
                    .and_then(|s| host.block_state_string(s))
                    .unwrap_or_default();
                // Named fallback colours are already calibrated; do not re-tint them.
                let named_color =
                    override_rgba.is_some() && named_block_color(&name) == override_rgba;
                if !named_color {
                    rgba = material_palette(&name, rgba);
                }
                // Biome tint for vegetation (safe fallback: no tint when biome unknown).
                if name.contains("grass") || name.contains("leaves") || name.contains("foliage") {
                    let biome = level_biome_at(wx, wz, y);
                    let (br, bg, bb) = biome_grass_tint(biome.as_deref());
                    for c in 0..3usize {
                        let f = [br, bg, bb][c];
                        rgba[c] = (f32::from(rgba[c]) * f).round().clamp(0.0, 255.0) as u8;
                    }
                }
                // Depth-dependent water colour (lighter shallows, darker saturated depths).
                if water_depth[idx] > 0 {
                    rgba = water_color(rgba, water_depth[idx]);
                    // Biome water tint (safe fallback: no tint).
                    let biome = level_biome_at(wx, wz, top_y);
                    let (br, bg, bb) = biome_water_tint(biome.as_deref());
                    for c in 0..3usize {
                        let f = [br, bg, bb][c];
                        rgba[c] = (f32::from(rgba[c]) * f).round().clamp(0.0, 255.0) as u8;
                    }
                } else {
                    // Subtle deterministic micro-variation on land to break flat spots.
                    let mv = surface_micro_variation(wx, wz);
                    for c in 0..3usize {
                        rgba[c] = (f32::from(rgba[c]) * mv).round().clamp(0.0, 255.0) as u8;
                    }
                }
                colors[idx * 4..idx * 4 + 4].copy_from_slice(&rgba);
            }
        }
    }
    // Water columns carry the water surface height (flat sea level) for clean relief on water.
    for idx in 0..256usize {
        if water_depth[idx] > 0 {
            heights[idx] = (water_surface_y[idx] as i32)
                .clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        }
    }
    // Coastline accent: darken land next to water, brighten shallow water next to land.
    for z in 0..16i32 {
        for x in 0..16i32 {
            let idx = (x + z * 16) as usize;
            if colors[idx * 4 + 3] == 0 {
                continue;
            }
            let is_water = water_depth[idx] > 0;
            let mut adjacent_water = false;
            let mut adjacent_land = false;
            for (nx, nz) in [(x - 1, z), (x + 1, z), (x, z - 1), (x, z + 1)] {
                if nx < 0 || nx > 15 || nz < 0 || nz > 15 {
                    continue;
                }
                let n_water = water_depth[(nx + nz * 16) as usize] > 0;
                if n_water {
                    adjacent_water = true;
                } else {
                    adjacent_land = true;
                }
            }
            let factor =
                coastline_accent(is_water, water_depth[idx], adjacent_water, adjacent_land);
            if (factor - 1.0).abs() > f32::EPSILON {
                for channel in 0..3 {
                    let value = (f32::from(colors[idx * 4 + channel]) * factor)
                        .round()
                        .clamp(0.0, 255.0);
                    colors[idx * 4 + channel] = value as u8;
                }
            }
        }
    }
    // Hillshade with seamless chunk borders: neighbour heights at the edges come from the
    // adjacent rendered tiles (fallback to own edge height when a neighbour is not rendered).
    let edges = load_neighbor_edges(api, dim, cx, cz);
    for z in 0..16i32 {
        for x in 0..16i32 {
            let idx = (x + z * 16) as usize;
            if colors[idx * 4 + 3] == 0 {
                continue;
            }
            let height = i32::from(heights[idx]);
            let (north, south, west, east) = neighbor_heights_at(&heights, &edges, x, z);
            let ao = ambient_occlusion(&heights, x, z);
            let factor = hillshade_factor(height, north, south, west, east) * ao;
            if (factor - 1.0).abs() > f32::EPSILON {
                for channel in 0..3 {
                    let value = (f32::from(colors[idx * 4 + channel]) * factor).round() as i32;
                    colors[idx * 4 + channel] = value.clamp(0, 255) as u8;
                }
            }
        }
    }
    Some((colors, heights))
}

fn render_pass(host: &mut dyn ServerHost, api: &OverloadAPI) {
    let budget = state().config.max_chunks_per_tick.max(1);
    let mut jobs = Vec::new();
    {
        let mut state = state();
        for _ in 0..budget {
            let Some(key) = state.dirty.pop_front() else {
                break;
            };
            state.dirty_set.remove(&key);
            jobs.push(key);
        }
    }
    if jobs.is_empty() {
        return;
    }
    let Ok(db) = api.storage_service() else {
        return;
    };
    for (dim, cx, cz) in jobs {
        let Some((colors, heights)) = render_chunk(host, api, &dim, cx, cz) else {
            continue;
        };
        match db.map_upsert_tile(&dim, cx, cz, &colors, &heights, RENDER_VERSION) {
            Ok(_) => mark_base_lod_dirty(&dim, cx, cz),
            Err(error) => api.logger().warn(
                host,
                format!("map: не удалось сохранить тайл {dim} ({cx}, {cz}): {error}"),
            ),
        }
    }
}

// --- module --------------------------------------------------------------------------------

pub struct MapModule;

pub static MAP: MapModule = MapModule;

impl OverloadModule for MapModule {
    fn name(&self) -> &'static str {
        "map"
    }

    fn required_capabilities(&self) -> &'static [crate::core::module::Capability] {
        &[crate::core::module::Capability::MapOverlayWrite]
    }

    fn is_config_enabled(&self, config: &crate::core::config::OverloadConfig) -> bool {
        config.map.enabled
    }

    fn on_enable(
        &self,
        api: &OverloadAPI,
        config: &crate::core::config::OverloadConfig,
    ) -> Result<(), String> {
        web::stop();
        let cfg = &config.map;
        if !cfg.enabled {
            {
                let mut state = state();
                state.config = cfg.clone();
                state.tables_ready = false;
                state.dirty.clear();
                state.dirty_set.clear();
                state.known_chunks.clear();
                state.players.clear();
                state.hidden_players.clear();
                state.dimensions.clear();
            }
            remove_auto_overlays(api);
            return Ok(());
        }
        if !cfg.tile_storage.trim().eq_ignore_ascii_case("sqlite") {
            state().config.enabled = false;
            return Err(format!(
                "map.tile_storage: поддерживается только \"sqlite\" (получено `{}`)",
                cfg.tile_storage
            ));
        }
        let db = match api.storage_service() {
            Ok(db) => db,
            Err(error) => {
                state().config.enabled = false;
                return Err(format!("map storage unavailable: {error}"));
            }
        };
        if let Err(error) = db.ensure_map_tables() {
            state().config.enabled = false;
            return Err(format!("map tables: {error}"));
        }
        let hidden = db
            .map_hidden_players()
            .unwrap_or_default()
            .into_iter()
            .collect();
        {
            let mut state = state();
            state.config = cfg.clone();
            state.tables_ready = true;
            state.dirty.clear();
            state.dirty_set.clear();
            state.known_chunks.clear();
            state.players.clear();
            state.hidden_players = hidden;
            state.known_warp_ids.clear();
            state.dimensions.clear();
            state.lod_dirty.clear();
            state.lod_dirty_set.clear();
            state.next_render = Instant::now() + render_interval(cfg);
        }
        let _ = seed_lod_dirty(api);
        sync_essential_overlays(api);
        if cfg.web.enabled {
            if let Err(error) = web::start(&cfg.web) {
                state().config.enabled = false;
                remove_auto_overlays(api);
                return Err(error);
            }
        }
        Ok(())
    }

    fn on_disable(&self, api: &OverloadAPI) {
        web::stop();
        {
            let mut state = state();
            state.tables_ready = false;
            state.dirty.clear();
            state.dirty_set.clear();
            state.known_chunks.clear();
            state.players.clear();
            state.dimensions.clear();
            state.lod_dirty.clear();
            state.lod_dirty_set.clear();
        }
        remove_auto_overlays(api);
    }

    fn on_tick(
        &self,
        host: &mut dyn ServerHost,
        api: &OverloadAPI,
        _config: &crate::core::config::OverloadConfig,
    ) {
        if !state().config.enabled {
            return;
        }
        let dimensions: Vec<String> = STANDARD_DIMENSIONS
            .iter()
            .filter(|dim| host.level(dim).is_some())
            .map(|dim| (*dim).to_owned())
            .collect();
        let sessions = api.sessions().all();
        let hidden = state().hidden_players.clone();
        let mut snapshots = Vec::new();
        let mut newly_dirty: Vec<(String, i32, i32)> = Vec::new();
        let mut online: HashSet<u128> = HashSet::with_capacity(sessions.len());
        {
            let mut state = state();
            for session in &sessions {
                online.insert(session.uuid);
                let Some(player) = host.player(session.uuid) else {
                    continue;
                };
                let Some(position) = player.entity().position(host) else {
                    continue;
                };
                let dim = player
                    .dimension(host)
                    .map(|dimension| dimension.to_string())
                    .unwrap_or_else(|| "minecraft:overworld".to_owned());
                let block_x = position[0].floor() as i32;
                let block_z = position[2].floor() as i32;
                let cx = block_x.div_euclid(16);
                let cz = block_z.div_euclid(16);
                let key = (dim.clone(), cx, cz);
                if state.known_chunks.get(&session.uuid) != Some(&key) {
                    state.known_chunks.insert(session.uuid, key.clone());
                    newly_dirty.push(key);
                }
                snapshots.push(MapPlayerSnapshot {
                    uuid: session.uuid,
                    name: session.name.clone(),
                    dim,
                    x: position[0],
                    y: position[1],
                    z: position[2],
                    authenticated: session.authenticated,
                });
            }
            state.known_chunks.retain(|uuid, _| online.contains(uuid));
            state.players = snapshots;
            state.dimensions = dimensions;
        }
        for (dim, cx, cz) in newly_dirty {
            mark_dirty_with_priority(&dim, cx, cz, true);
        }
        let _ = hidden;
        process_backfill(host, api);
        process_lod(host, api);
        let due = {
            let mut state = state();
            let now = Instant::now();
            if now < state.next_render {
                return;
            }
            state.next_render = now + render_interval(&state.config);
            true
        };
        if due {
            sync_essential_overlays(api);
            render_pass(host, api);
        }
    }
}

// --- commands ------------------------------------------------------------------------------

pub fn register_commands(event: &mut RegisterCommandsEvent<'_>) {
    event.commands.push(Command::new("map"));
    event.commands.push(Command::new("map layers"));
    event.commands.push(Command::new("map hide"));
    event.commands.push(Command::new("map show"));
    event.commands.push(Command::new("map render"));
    event.commands.push(Command::new("map backfill"));
    event
        .commands
        .push(Command::new("map backfill disk [radius:integer]"));
    event
        .commands
        .push(Command::new("map backfill forceload [radius:integer]"));
    event.commands.push(Command::new(
        "map backfill forceload force [radius:integer]",
    ));
    event.commands.push(Command::new("map backfill status"));
    event.commands.push(Command::new("map backfill pause"));
    event.commands.push(Command::new("map backfill resume"));
    event.commands.push(Command::new("map backfill cancel"));
    event.commands.push(Command::new("map lod rebuild"));
}

fn player_uuid(source: &CommandSource) -> Option<u128> {
    match source {
        CommandSource::Player { player, .. } => Some(player.uuid()),
        _ => None,
    }
}

fn has_perm(api: &OverloadAPI, source: &CommandSource, node: &str) -> bool {
    match source {
        CommandSource::Console { .. } => true,
        CommandSource::Player { player, .. } => api.has_permission(player.uuid(), node),
        _ => false,
    }
}

fn player_position(host: &mut dyn ServerHost, uuid: u128) -> Option<(String, f64, f64, f64)> {
    let player = host.player(uuid)?;
    let position = player.entity().position(host)?;
    let dim = player
        .dimension(host)
        .map(|dimension| dimension.to_string())
        .unwrap_or_else(|| "minecraft:overworld".to_owned());
    Some((dim, position[0], position[1], position[2]))
}

fn player_chunk(px: f64, pz: f64) -> (i32, i32) {
    (
        (px.floor() as i32).div_euclid(16),
        (pz.floor() as i32).div_euclid(16),
    )
}

pub fn run_mod_command(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    event: &mut RunModCommandEvent<'_>,
) -> Flow {
    let Some(root) = event.command.literals.first() else {
        return Flow::Continue;
    };
    if !root.eq_ignore_ascii_case("map") {
        return Flow::Continue;
    }
    let subcommand = event
        .command
        .literals
        .get(1)
        .map(|literal| literal.to_ascii_lowercase());
    let lines = match subcommand.as_deref() {
        None => cmd_summary(host, api, event.source),
        Some("layers") => cmd_layers(api, event.source),
        Some("hide") => cmd_set_hidden(host, api, event.source, true),
        Some("show") => cmd_set_hidden(host, api, event.source, false),
        Some("render") => cmd_render(host, api, event.source),
        Some("backfill") | Some("fullrender") => {
            cmd_backfill(host, api, event.source, event.command)
        }
        Some("lod") => cmd_lod(api, event.source, event.command),
        Some(_) => vec![plain(
            "Usage: /map, /map layers, /map hide, /map show, /map render, /map backfill, /map lod rebuild",
        )],
    };
    for line in lines {
        let _ = host.commands().feedback(line);
    }
    Flow::Cancel
}

fn map_disabled() -> Text {
    yellow("2D-карта отключена в конфигурации (map.enabled = false).")
}

fn cmd_summary(host: &mut dyn ServerHost, api: &OverloadAPI, source: &CommandSource) -> Vec<Text> {
    if !has_perm(api, source, PERM_MAP_USE) {
        return vec![red(format!(
            "Недостаточно прав: нужно право {PERM_MAP_USE}."
        ))];
    }
    let Some(uuid) = player_uuid(source) else {
        return vec![red("Команда доступна только игроку.")];
    };
    let Some((dim, px, py, pz)) = player_position(host, uuid) else {
        return vec![red("Игрок не в сети.")];
    };
    let (cx, cz) = player_chunk(px, pz);
    let enabled = state().config.enabled;
    let mut lines = vec![plain(format!(
        "Чанк: ({cx}, {cz}) • координаты: {px:.1}, {py:.1}, {pz:.1} • мир: {dim}"
    ))];
    if !enabled {
        lines.push(map_disabled());
    } else {
        let tiles = api
            .storage_service()
            .ok()
            .and_then(|db| db.map_tiles_count().ok())
            .unwrap_or(0);
        let (queued, hidden) = {
            let state = state();
            (state.dirty.len(), state.hidden_players.contains(&uuid))
        };
        lines.push(plain(format!(
            "2D-карта: включена • тайлов: {tiles} • в очереди: {queued} • скрыты на карте: {}",
            if hidden { "да" } else { "нет" }
        )));
        let web_cfg = state().config.web.clone();
        if let Some((url, clickable)) = web::map_link(&web_cfg) {
            if clickable {
                let mut style = TextStyle::default();
                style.color = Some("aqua".to_owned());
                style.underlined = Some(true);
                style.click = Some(TextClick::OpenUrl(url.clone()));
                style.hover = Some(TextHover::Text(Box::new(plain(format!(
                    "Открыть веб-карту: {url}"
                )))));
                lines.push(Text::literal(format!("Веб-карта: {url}")).with_style(style));
            } else {
                lines.push(yellow(format!(
                    "Веб-карта: {url} (локально: http://127.0.0.1:{}/)",
                    url.rsplit(':')
                        .next()
                        .and_then(|tail| tail.trim_end_matches('/').parse::<u16>().ok())
                        .unwrap_or(8088)
                )));
            }
        }
        let mut markers: Vec<(f64, MapMarker)> = api
            .map_markers()
            .into_iter()
            .filter(|marker| marker.dim.eq_ignore_ascii_case(&dim))
            .map(|marker| {
                let dx = marker.x - px;
                let dy = marker.y - py;
                let dz = marker.z - pz;
                ((dx * dx + dy * dy + dz * dz).sqrt(), marker)
            })
            .collect();
        markers.sort_by(|left, right| left.0.total_cmp(&right.0));
        if markers.is_empty() {
            lines.push(plain("Маркеров в этом мире нет."));
        } else {
            lines.push(yellow("Ближайшие маркеры:"));
            for (distance, marker) in markers.into_iter().take(3) {
                lines.push(plain(format!(
                    " - {} [{}] ({:.0}, {:.0}, {:.0}) — {:.1} м",
                    marker.label, marker.layer, marker.x, marker.y, marker.z, distance
                )));
            }
        }
        let mut regions: Vec<(f64, MapRegion)> = api
            .map_regions()
            .into_iter()
            .filter(|region| region.dim.eq_ignore_ascii_case(&dim))
            .map(|region| {
                let inside = region
                    .chunks
                    .iter()
                    .any(|chunk| chunk[0] == cx && chunk[1] == cz);
                let distance = if inside {
                    0.0
                } else if !region.chunks.is_empty() {
                    region
                        .chunks
                        .iter()
                        .map(|chunk| {
                            let bx = f64::from(chunk[0] * 16 + 8) - px;
                            let bz = f64::from(chunk[1] * 16 + 8) - pz;
                            (bx * bx + bz * bz).sqrt()
                        })
                        .fold(f64::INFINITY, f64::min)
                } else if !region.polygon.is_empty() {
                    region
                        .polygon
                        .iter()
                        .map(|point| {
                            let bx = f64::from(point[0]) - px;
                            let bz = f64::from(point[1]) - pz;
                            (bx * bx + bz * bz).sqrt()
                        })
                        .fold(f64::INFINITY, f64::min)
                } else {
                    f64::INFINITY
                };
                (distance, region)
            })
            .collect();
        regions.sort_by(|left, right| left.0.total_cmp(&right.0));
        if regions.is_empty() {
            lines.push(plain("Регионов в этом мире нет."));
        } else {
            lines.push(yellow("Ближайшие регионы:"));
            for (distance, region) in regions.into_iter().take(3) {
                let position = if distance <= 0.0 {
                    "внутри".to_owned()
                } else if distance.is_finite() {
                    format!("{distance:.1} м")
                } else {
                    "нет границ".to_owned()
                };
                lines.push(plain(format!(
                    " - {} [{}] — {position}",
                    region.name, region.layer
                )));
            }
        }
    }
    lines
}

fn cmd_layers(api: &OverloadAPI, source: &CommandSource) -> Vec<Text> {
    if !has_perm(api, source, PERM_MAP_USE) {
        return vec![red(format!(
            "Недостаточно прав: нужно право {PERM_MAP_USE}."
        ))];
    }
    if !is_enabled() {
        return vec![map_disabled()];
    }
    let markers = api.map_markers();
    let regions = api.map_regions();
    let mut layers: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for marker in &markers {
        layers.entry(marker.layer.clone()).or_default().0 += 1;
    }
    for region in &regions {
        layers.entry(region.layer.clone()).or_default().1 += 1;
    }
    if layers.is_empty() {
        return vec![yellow("Слоёв карты пока нет.")];
    }
    let mut lines = vec![yellow(format!("Слои карты ({}):", layers.len()))];
    for (layer, (marker_count, region_count)) in layers {
        lines.push(plain(format!(
            " - {layer}: маркеров {marker_count}, регионов {region_count}"
        )));
    }
    lines
}

fn cmd_set_hidden(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    source: &CommandSource,
    hidden: bool,
) -> Vec<Text> {
    if !has_perm(api, source, PERM_MAP_PRIVACY) {
        return vec![red(format!(
            "Недостаточно прав: нужно право {PERM_MAP_PRIVACY}."
        ))];
    }
    let Some(uuid) = player_uuid(source) else {
        return vec![red("Команда доступна только игроку.")];
    };
    if !is_enabled() {
        return vec![map_disabled()];
    }
    let db = match api.storage_service() {
        Ok(db) => db,
        Err(error) => return vec![red(format!("Хранилище недоступно: {error}"))],
    };
    if let Err(error) = db.set_map_hidden(uuid, hidden) {
        return vec![red(format!(
            "Не удалось сохранить настройку карты: {error}"
        ))];
    }
    {
        let mut state = state();
        if hidden {
            state.hidden_players.insert(uuid);
        } else {
            state.hidden_players.remove(&uuid);
        }
    }
    let _ = host;
    vec![if hidden {
        green("Вы скрыты на карте мира.")
    } else {
        green("Вы снова видны на карте мира.")
    }]
}

fn cmd_render(host: &mut dyn ServerHost, api: &OverloadAPI, source: &CommandSource) -> Vec<Text> {
    if !has_perm(api, source, PERM_MAP_ADMIN) {
        return vec![red(format!(
            "Недостаточно прав: нужно право {PERM_MAP_ADMIN}."
        ))];
    }
    let Some(uuid) = player_uuid(source) else {
        return vec![red("Команда доступна только игроку.")];
    };
    if !is_enabled() {
        return vec![map_disabled()];
    }
    let Some((dim, px, _py, pz)) = player_position(host, uuid) else {
        return vec![red("Игрок не в сети.")];
    };
    let (cx, cz) = player_chunk(px, pz);
    mark_dirty_with_priority(&dim, cx, cz, true);
    state().next_render = Instant::now();
    vec![green(format!(
        "Чанк ({cx}, {cz}) в {dim} поставлен в очередь перерендера."
    ))]
}

fn cmd_backfill(
    host: &mut dyn ServerHost,
    api: &OverloadAPI,
    source: &CommandSource,
    invocation: &CommandInvocation,
) -> Vec<Text> {
    if !has_perm(api, source, PERM_MAP_ADMIN) {
        return vec![red(format!(
            "Недостаточно прав: нужно право {PERM_MAP_ADMIN}."
        ))];
    }
    if !is_enabled() {
        return vec![map_disabled()];
    }
    let sub = invocation
        .literals
        .get(2)
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    // Handle "force" as subcommand: /map backfill forceload force [radius]
    let (sub, force_override) = if sub == "force" {
        ("forceload".to_owned(), true)
    } else {
        (sub, false)
    };
    match sub.as_str() {
        "loaded" | "" => {
            if !has_perm(api, source, PERM_MAP_ADMIN) {
                return vec![red(format!(
                    "Недостаточно прав: нужно право {PERM_MAP_ADMIN}."
                ))];
            }
            if !is_enabled() {
                return vec![map_disabled()];
            }
            let dim = "minecraft:overworld".to_owned();
            let mut queued = 0usize;
            let radius = 8i32;
            for cx in -radius..=radius {
                for cz in -radius..=radius {
                    if let Some(level) = host.level(&dim) {
                        if let Some(chunk) = level.chunk_ref(host, [cx, cz]) {
                            if chunk.loaded(host) {
                                mark_dirty_with_priority(&dim, cx, cz, false);
                                queued += 1;
                            }
                        }
                    }
                }
            }
            state().next_render = std::time::Instant::now();
            return vec![green(format!(
                "map backfill queued: {queued} loaded chunks"
            ))];
        }
        "status" => {
            let st = state();
            match &st.backfill {
                Some(b) => vec![plain(format!(
                    "backfill: {} scanned={} loaded={} rendered={} skipped={} errors={} pending={} remaining={}",
                    if b.paused {
                        "paused"
                    } else if b.done {
                        "done"
                    } else {
                        "running"
                    },
                    b.scanned,
                    b.loaded,
                    b.rendered,
                    b.skipped,
                    b.errors,
                    b.pending.len(),
                    b.positions.len().saturating_sub(b.cursor)
                ))],
                None => vec![plain("backfill: idle")],
            }
        }
        "pause" => {
            let mut st = state();
            if let Some(b) = st.backfill.as_mut() {
                b.paused = true;
                b.pause_reason = Some("manual".into());
            }
            vec![plain("backfill paused")]
        }
        "resume" => {
            let mut st = state();
            if let Some(b) = st.backfill.as_mut() {
                b.paused = false;
                b.pause_reason = None;
            }
            vec![plain("backfill resumed")]
        }
        "cancel" => {
            let mut st = state();
            st.backfill = None;
            vec![plain("backfill cancelled")]
        }
        "disk" | "forceload" => {
            let force_load = sub == "forceload"
                || force_override
                || invocation
                    .literals
                    .iter()
                    .any(|l| l == "forceload" || l == "--force-load");
            let cfg_fl_enabled = state().config.backfill.force_load_enabled;
            let force_load = force_load && cfg_fl_enabled;
            let radius = invocation
                .arguments
                .iter()
                .find(|a| a.name == "radius")
                .and_then(|a| match a.value {
                    CommandArgumentValue::Integer(v) => Some(v as i32),
                    _ => None,
                })
                .unwrap_or(64)
                .clamp(1, 1024);
            if force_load {
                let cap = state().config.backfill.force_load_max_radius.max(1);
                if radius > cap {
                    return vec![red(format!(
                        "radius {} exceeds force_load_max_radius {}",
                        radius, cap
                    ))];
                }
            }
            let force = force_override
                || invocation
                    .literals
                    .iter()
                    .any(|l| l == "force" || l == "--force");
            let positions = backfill_positions(radius);
            let mut st = state();
            st.backfill = Some(BackfillTask {
                dim: "minecraft:overworld".into(),
                positions,
                cursor: 0,
                pending: std::collections::HashMap::new(),
                pending_force: Vec::new(),
                force,
                force_load,
                radius,
                scanned: 0,
                loaded: 0,
                rendered: 0,
                skipped: 0,
                errors: 0,
                paused: false,
                pause_reason: None,
                done: false,
            });
            vec![green(format!("disk backfill started: radius {radius}"))]
        }
        _ => vec![plain(
            "Usage: /map backfill [disk [radius] [--force]] | status | pause | resume | cancel",
        )],
    }
}

fn cmd_lod(api: &OverloadAPI, source: &CommandSource, invocation: &CommandInvocation) -> Vec<Text> {
    if !has_perm(api, source, PERM_MAP_ADMIN) {
        return vec![red(format!(
            "Недостаточно прав: нужно право {PERM_MAP_ADMIN}."
        ))];
    }
    if !is_enabled() {
        return vec![map_disabled()];
    }
    let sub = invocation
        .literals
        .get(2)
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if sub != "rebuild" {
        return vec![plain("Usage: /map lod rebuild")];
    }
    let Ok(db) = api.storage_service() else {
        return vec![red("Хранилище недоступно.")];
    };
    let parents = db.map_base_parents(1).unwrap_or_default();
    {
        let mut st = state();
        st.lod_dirty.clear();
        st.lod_dirty_set.clear();
    }
    let mut st = state();
    let mut added = 0usize;
    for (dim, x, y) in parents {
        let key = (dim, 1, x, y);
        if st.lod_dirty_set.insert(key.clone()) {
            st.lod_dirty.push_back(key);
            added += 1;
        }
    }
    vec![green(format!(
        "LOD rebuild queued: {added} z1 tiles (z1..z{MAX_LOD_LEVEL})"
    ))]
}

fn process_backfill(host: &mut dyn ServerHost, api: &OverloadAPI) {
    let mut st = state();
    let Some(mut task) = st.backfill.clone() else {
        return;
    };
    if task.done || task.paused {
        st.backfill = Some(task);
        return;
    }
    let (rate, _) = host.tick_stats();
    let tps = if rate.is_finite() && rate > 0.0 {
        rate
    } else {
        20.0
    };
    let cfg = st.config.clone();
    let online = api.sessions().all().len();
    if tps < cfg.backfill.min_tps_threshold as f32 {
        task.paused = true;
        task.pause_reason = Some(format!("TPS {:.1}", tps));
        st.backfill = Some(task);
        return;
    }
    if cfg.backfill.pause_if_players_online && online > 0 {
        task.paused = true;
        task.pause_reason = Some("players online".into());
        st.backfill = Some(task);
        return;
    }
    let db = match api.storage_service() {
        Ok(d) => d,
        Err(_) => {
            st.backfill = Some(task);
            return;
        }
    };
    let batch = if task.force_load {
        cfg.backfill.force_load_batch_size.max(1)
    } else {
        cfg.backfill.batch_size.max(1)
    };
    let mut started = 0usize;
    // LOD invalidations are applied after releasing the state lock (mark_lod_dirty locks it).
    let mut lod_updates: Vec<(String, i32, i32)> = Vec::new();
    // process force-load pending (chunks triggered last tick)
    let mut still_pending = Vec::new();
    for (cx, cz, waited) in task.pending_force.drain(..) {
        let level = match host.level(&task.dim) {
            Some(l) => l,
            None => {
                still_pending.push((cx, cz, waited));
                continue;
            }
        };
        let chunk = level.chunk_ref(host, [cx, cz]);
        let loaded = chunk.map(|c| c.loaded(host)).unwrap_or(false);
        if loaded {
            if let Some(chunk) = chunk {
                let _ = chunk.set_forced(host, false);
            }
            if let Some((colors, heights)) = render_chunk(host, api, &task.dim, cx, cz) {
                match db.map_upsert_tile(&task.dim, cx, cz, &colors, &heights, RENDER_VERSION) {
                    Ok(_) => {
                        lod_updates.push((task.dim.clone(), cx, cz));
                        task.loaded += 1;
                        task.rendered += 1;
                    }
                    Err(_) => task.errors += 1,
                }
            } else {
                task.errors += 1;
            }
            task.scanned += 1;
        } else {
            let w = waited + 1;
            if w > 500 {
                task.scanned += 1;
                task.skipped += 1;
            } else {
                still_pending.push((cx, cz, w));
            }
        }
    }
    task.pending_force = still_pending;
    // disk path: process completed reads (kept for compatibility, returns Missing on this world)
    if !task.force_load {
        let pending_ids: Vec<u64> = task.pending.keys().copied().collect();
        for rid in pending_ids {
            let level = match host.level(&task.dim) {
                Some(l) => l,
                None => break,
            };
            let state_str = level
                .saved_chunk_state(host, rid)
                .map(|s| format!("{:?}", s));
            match state_str.as_deref() {
                Some("Ready") => {
                    let sections = level.saved_chunk_take(host, rid);
                    let (cx, cz, _) = task.pending.remove(&rid).unwrap();
                    task.scanned += 1;
                    let _ = sections;
                    task.skipped += 1;
                    let _ = (cx, cz);
                }
                Some("Failed") | Some("Absent") | Some("Missing") => {
                    let (cx, cz, _) = task.pending.remove(&rid).unwrap();
                    task.scanned += 1;
                    task.skipped += 1;
                    let _ = (cx, cz);
                }
                _ => {
                    if let Some(e) = task.pending.get_mut(&rid) {
                        e.2 += 1;
                        if e.2 > 50 {
                            let (cx, cz, _) = task.pending.remove(&rid).unwrap();
                            task.scanned += 1;
                            task.skipped += 1;
                            let _ = (cx, cz);
                        }
                    }
                }
            }
        }
    }
    // start new positions
    while started < batch && task.cursor < task.positions.len() {
        let (cx, cz) = task.positions[task.cursor];
        task.cursor += 1;
        if !task.force {
            if let Ok(Some(existing)) = db.map_tile(&task.dim, cx, cz) {
                if existing.render_version >= RENDER_VERSION {
                    task.scanned += 1;
                    task.skipped += 1;
                    continue;
                }
            }
        }
        if task.force_load {
            let level = match host.level(&task.dim) {
                Some(l) => l,
                None => break,
            };
            if let Some(chunk) = level.chunk_ref(host, [cx, cz]) {
                let _ = chunk.set_forced(host, true);
                task.pending_force.push((cx, cz, 0));
                started += 1;
            } else {
                task.errors += 1;
                task.scanned += 1;
            }
        } else {
            let level = match host.level(&task.dim) {
                Some(l) => l,
                None => break,
            };
            match level.read_saved_chunk(host, [cx, cz]) {
                Some(rid) => {
                    task.pending.insert(rid, (cx, cz, 0));
                    started += 1;
                }
                None => {
                    task.scanned += 1;
                    task.skipped += 1;
                }
            }
        }
    }
    if task.cursor >= task.positions.len()
        && task.pending.is_empty()
        && task.pending_force.is_empty()
    {
        task.done = true;
        log_unknown_colors_once(host, api);
    }
    st.backfill = Some(task);
    drop(st);
    for (dim, cx, cz) in lod_updates {
        mark_base_lod_dirty(&dim, cx, cz);
    }
}

// --- ai_api / web read helpers -------------------------------------------------------------

/// Normalises a dimension query (`overworld` -> `minecraft:overworld`).
pub(crate) fn normalize_map_dim(raw: &str) -> String {
    let dim = raw.trim().to_ascii_lowercase();
    if dim.is_empty() {
        "minecraft:overworld".into()
    } else if dim.contains(':') {
        dim
    } else {
        format!("minecraft:{dim}")
    }
}

fn colors_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// `GET /api/v1/map/meta` payload.
pub(crate) fn api_meta_json(api: &OverloadAPI) -> Value {
    let (config, tracked_players, dirty_len, dimensions) = {
        let state = state();
        (
            state.config.clone(),
            state.players.len(),
            state.dirty.len(),
            state.dimensions.clone(),
        )
    };
    let markers = api.map_markers();
    let regions = api.map_regions();
    let mut layers: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for marker in &markers {
        layers.entry(marker.layer.clone()).or_default().0 += 1;
    }
    for region in &regions {
        layers.entry(region.layer.clone()).or_default().1 += 1;
    }
    let layers_json: Vec<Value> = layers
        .into_iter()
        .map(|(layer, (marker_count, region_count))| {
            json!({ "layer": layer, "markers": marker_count, "regions": region_count })
        })
        .collect();
    let (tile_total, tiles_by_dim) = if config.enabled {
        match api.storage_service() {
            Ok(db) => (
                db.map_tiles_count().unwrap_or(0),
                db.map_tiles_by_dim().unwrap_or_default(),
            ),
            Err(_) => (0, Vec::new()),
        }
    } else {
        (0, Vec::new())
    };
    let mut dims: BTreeSet<String> = dimensions.into_iter().collect();
    for (dim, _count) in &tiles_by_dim {
        dims.insert(dim.clone());
    }
    for marker in &markers {
        dims.insert(marker.dim.clone());
    }
    for region in &regions {
        dims.insert(region.dim.clone());
    }
    let mut by_dim = serde_json::Map::new();
    for (dim, count) in &tiles_by_dim {
        by_dim.insert(dim.clone(), json!(count));
    }
    json!({
        "enabled": config.enabled,
        "settings": {
            "render_interval_ms": config.render_interval_ms,
            "max_chunks_per_tick": config.max_chunks_per_tick,
            "show_players": config.show_players,
            "hide_unauthenticated": config.hide_unauthenticated,
            "default_zoom": config.default_zoom,
            "tile_storage": config.tile_storage
        },
        "dimensions": dims.into_iter().collect::<Vec<_>>(),
        "layers": layers_json,
        "tiles_rendered": tile_total,
        "tiles": { "total": tile_total, "by_dimension": Value::Object(by_dim) },
        "queue": { "dirty": dirty_len },
        "players_tracked": tracked_players,
        "markers": markers.len(),
        "regions": regions.len()
    })
}

/// `GET /api/v1/map/overlays?dim=&layer=` payload.
pub(crate) fn api_overlays_json(
    api: &OverloadAPI,
    dim: Option<&str>,
    layer: Option<&str>,
) -> Value {
    let (config, hidden, players) = {
        let state = state();
        (
            state.config.clone(),
            state.hidden_players.clone(),
            state.players.clone(),
        )
    };
    let markers: Vec<MapMarker> = api
        .map_markers()
        .into_iter()
        .filter(|marker| {
            dim.is_none_or(|dim| marker.dim.eq_ignore_ascii_case(dim))
                && layer.is_none_or(|layer| marker.layer.eq_ignore_ascii_case(layer))
        })
        .collect();
    let regions: Vec<MapRegion> = api
        .map_regions()
        .into_iter()
        .filter(|region| {
            dim.is_none_or(|dim| region.dim.eq_ignore_ascii_case(dim))
                && layer.is_none_or(|layer| region.layer.eq_ignore_ascii_case(layer))
        })
        .collect();
    let player_records: Vec<Value> = if config.enabled && config.show_players {
        players
            .into_iter()
            .filter(|player| {
                dim.is_none_or(|dim| player.dim.eq_ignore_ascii_case(dim))
                    && (!config.hide_unauthenticated || player.authenticated)
                    && !hidden.contains(&player.uuid)
            })
            .map(|player| {
                let (cx, cz) = player_chunk(player.x, player.z);
                json!({
                    "uuid": uuid_key(player.uuid),
                    "name": player.name,
                    "dim": player.dim,
                    "x": player.x,
                    "y": player.y,
                    "z": player.z,
                    "cx": cx,
                    "cz": cz,
                    "authenticated": player.authenticated
                })
            })
            .collect()
    } else {
        Vec::new()
    };
    json!({
        "dim": dim,
        "layer": layer,
        "markers": markers,
        "regions": regions,
        "players": player_records,
        "counts": {
            "markers": markers.len(),
            "regions": regions.len(),
            "players": player_records.len()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hillshade_factor_flat() {
        // Flat terrain: all neighbours same height.
        let f = hillshade_factor(10, 10, 10, 10, 10);
        assert!((f - 1.0).abs() < 0.01, "flat should be ~1.0, got {}", f);
    }

    #[test]
    fn hillshade_factor_clamped() {
        // Extreme height difference should stay within the readable range.
        let f = hillshade_factor(0, 100, -100, 100, -100);
        assert!(f >= 0.78 && f <= 1.18, "clamped range, got {}", f);
    }

    #[test]
    fn hillshade_factor_no_panic_at_boundaries() {
        // Chunk boundary: neighbours equal to self.
        let f = hillshade_factor(i32::MIN, i32::MIN, i32::MIN, i32::MIN, i32::MIN);
        assert!(f.is_finite());
        let f2 = hillshade_factor(i32::MAX, i32::MAX, i32::MAX, i32::MAX, i32::MAX);
        assert!(f2.is_finite());
    }

    #[test]
    fn hillshade_factor_readable_for_small_slopes() {
        let lit = hillshade_factor(10, 10, 10, 9, 11);
        assert!(
            lit > 1.05 && lit <= 1.22,
            "lit slope should brighten, got {}",
            lit
        );
        let shaded = hillshade_factor(10, 10, 10, 11, 9);
        assert!(
            shaded < 0.951 && shaded >= 0.68,
            "shaded slope should darken, got {}",
            shaded
        );
        let perp = hillshade_factor(10, 11, 9, 9, 11);
        assert!(
            perp > 1.01 && perp < 1.08,
            "perpendicular slope must not cancel, got {}",
            perp
        );
    }

    #[test]
    fn ambient_occlusion_darkens_pits_and_is_safe() {
        let mut heights = vec![0i16; 256];
        for (_i, h) in heights.iter_mut().enumerate() {
            *h = 0;
        }
        // center surrounded by higher terrain -> darker.
        heights[8 * 16 + 8] = 0;
        for dz in -1i32..=1 {
            for dx in -1i32..=1 {
                if dx == 0 && dz == 0 {
                    continue;
                }
                heights[((8 + dx) + (8 + dz) * 16) as usize] = 5;
            }
        }
        let ao = ambient_occlusion(&heights, 8, 8);
        assert!(ao < 1.0 && ao >= 0.78, "pit should be darker, got {}", ao);
        // flat terrain -> 1.0
        let flat = vec![10i16; 256];
        assert_eq!(ambient_occlusion(&flat, 5, 5), 1.0);
        // out of bounds -> 1.0 (no panic)
        assert_eq!(ambient_occlusion(&flat, -1, 5), 1.0);
        assert_eq!(ambient_occlusion(&flat, 16, 5), 1.0);
        assert_eq!(ambient_occlusion(&[0i16; 10], 5, 5), 1.0);
    }

    #[test]
    fn surface_micro_variation_is_deterministic_and_bounded() {
        let a = surface_micro_variation(10, 20);
        let b = surface_micro_variation(10, 20);
        assert_eq!(a, b, "variation must be deterministic");
        assert!((0.94..=1.06).contains(&a));
        // Different positions can differ.
        let c = surface_micro_variation(100, 200);
        assert!((0.94..=1.06).contains(&c));
    }

    #[test]
    fn chunk_boundary_neighbors_come_from_adjacent_tiles_with_fallback() {
        let mut heights = vec![0i16; 256];
        for z in 0..16 {
            for x in 0..16 {
                heights[(x + z * 16) as usize] = (z * 16 + x) as i16;
            }
        }
        let edges = NeighborEdges {
            north: Some([100; 16]),
            south: Some([200; 16]),
            west: Some([300; 16]),
            east: Some([400; 16]),
        };
        let (north, south, west, east) = neighbor_heights_at(&heights, &edges, 0, 0);
        assert_eq!(
            north, 100,
            "north border takes height from north neighbour tile"
        );
        assert_eq!(
            west, 300,
            "west border takes height from west neighbour tile"
        );
        assert_eq!(south, i32::from(heights[16]), "south inside the same tile");
        assert_eq!(east, i32::from(heights[1]), "east inside the same tile");
        // Fallback: unrendered neighbour -> own edge height, no seam highlight.
        let (north_fb, _, _, _) = neighbor_heights_at(&heights, &NeighborEdges::default(), 0, 0);
        assert_eq!(north_fb, i32::from(heights[0]));
        // Corner cell 15,15 picks east/south edges of adjacent tiles.
        let (_, south2, _, east2) = neighbor_heights_at(&heights, &edges, 15, 15);
        assert_eq!(south2, 200);
        assert_eq!(east2, 400);
        // Edge extraction helpers.
        assert_eq!(edge_column(&heights, 15).unwrap()[3], heights[15 + 3 * 16]);
        assert_eq!(edge_row(&heights, 15).unwrap()[7], heights[7 + 15 * 16]);
        assert!(edge_column(&heights, 16).is_none());
        assert!(edge_row(&[0i16; 10], 0).is_none());
    }

    #[test]
    fn water_color_gradient_is_clean_blue_and_darkens_with_depth() {
        let base = [179, 179, 255, 255];
        assert_eq!(water_color(base, 0), base);
        assert_eq!(water_color(base, -3), base);
        let shallow = water_color(base, 1);
        let mid = water_color(base, 8);
        let deep = water_color(base, 24);
        let lum = |c: [u8; 4]| i32::from(c[0]) + i32::from(c[1]) + i32::from(c[2]);
        assert!(
            lum(shallow) > lum(mid) && lum(mid) > lum(deep),
            "gradient must be monotonic"
        );
        assert!(
            shallow[2] > shallow[0] + 80,
            "shallow should be clear blue, got {:?}",
            shallow
        );
        assert!(deep[2] > deep[0], "deep should stay blue, got {:?}", deep);
        assert!(
            deep[0] < 60 && deep[1] < 80 && deep[2] < 140,
            "deep water should be dark navy, got {:?}",
            deep
        );
        // Depth clamps at 24.
        assert_eq!(water_color(base, 40), deep);
        // Pure water base (r≈g, b>r+40) is replaced with the clean blue ramp.
        let pure = water_color([179, 179, 255, 255], 8);
        assert!(
            pure[2] > pure[0] + 80,
            "pure water stays clean blue, got {:?}",
            pure
        );
        // Underwater structure (non-water base) is blended: deep water strongly mutes it.
        let struct_shallow = water_color([200, 180, 60, 255], 2);
        let struct_deep = water_color([200, 180, 60, 255], 16);
        let lum = |c: [u8; 4]| i32::from(c[0]) + i32::from(c[1]) + i32::from(c[2]);
        assert!(
            lum(struct_deep) < lum(struct_shallow),
            "deep water mutes more, got {:?} vs {:?}",
            struct_deep,
            struct_shallow
        );
        // Neon cap: a very bright block (sea lantern) is muted even in shallow water.
        let neon = water_color([255, 255, 200, 255], 2);
        assert!(
            neon[0] < 200 && neon[1] < 220,
            "neon breakthrough capped, got {:?}",
            neon
        );
    }

    #[test]
    fn material_palette_calms_grass_and_shifts_ice_to_blue() {
        let grass = material_palette("minecraft:grass_block", [127, 178, 56, 255]);
        assert!(
            grass[0] < 127 && grass[1] < 178,
            "grass should be calmer, got {:?}",
            grass
        );
        let leaves = material_palette("minecraft:oak_leaves", [127, 178, 56, 255]);
        assert!(
            leaves[1] < grass[1],
            "leaves darker than grass, got {:?} vs {:?}",
            leaves,
            grass
        );
        let ice = material_palette("minecraft:packed_ice", [180, 180, 255, 255]);
        assert!(
            ice[0] < ice[1] && ice[1] <= ice[2],
            "ice shifted toward blue, got {:?}",
            ice
        );
        let sand = material_palette("minecraft:sand", [254, 240, 168, 255]);
        assert!(
            sand[0] > sand[1] && sand[1] > sand[2],
            "sand should be warm beige, got {:?}",
            sand
        );
        assert!(
            sand[2] < 150,
            "sand must not be acid yellow, got {:?}",
            sand
        );
        assert_eq!(
            material_palette("minecraft:dirt", [100, 80, 60, 255]),
            [100, 80, 60, 255]
        );
    }

    #[test]
    fn biome_grass_tint_falls_back_to_neutral() {
        assert_eq!(biome_grass_tint(None), (1.0, 1.0, 1.0));
    }

    #[test]
    fn biome_grass_tint_varies_by_biome() {
        let dark = biome_grass_tint(Some("minecraft:dark_forest"));
        let plains = biome_grass_tint(Some("minecraft:plains"));
        assert!(
            dark.0 < plains.0 && dark.1 < plains.1,
            "dark forest darker, got {:?} vs {:?}",
            dark,
            plains
        );
        let swamp = biome_grass_tint(Some("minecraft:swamp"));
        assert!(
            swamp.0 < 0.8 && swamp.1 < 0.85,
            "swamp darker/brownish, got {:?}",
            swamp
        );
    }

    #[test]
    fn biome_water_tint_swamp_brownish() {
        assert_eq!(biome_water_tint(None), (1.0, 1.0, 1.0));
        let swamp = biome_water_tint(Some("minecraft:swamp"));
        assert!(
            swamp.0 < 1.0 && swamp.1 < 1.0 && swamp.2 < 1.0,
            "swamp water brownish, got {:?}",
            swamp
        );
        let ocean = biome_water_tint(Some("minecraft:ocean"));
        assert_eq!(ocean, (1.0, 1.0, 1.0));
    }

    #[test]
    fn coastline_accent_marks_land_and_shallow_water_edges() {
        assert!(
            coastline_accent(false, 0, true, false) < 1.0,
            "land next to water is darkened"
        );
        assert_eq!(coastline_accent(false, 0, false, false), 1.0);
        assert!(
            coastline_accent(true, 2, false, true) > 1.0,
            "shallow water next to land is brightened"
        );
        assert_eq!(
            coastline_accent(true, 10, false, true),
            1.0,
            "deep water not accented"
        );
        assert_eq!(coastline_accent(true, 2, false, false), 1.0);
    }

    #[test]
    fn backfill_positions_start_at_center_and_grow_outwards() {
        let positions = backfill_positions(2);
        assert_eq!(positions.len(), 25);
        assert_eq!(positions[0], (0, 0));
        let mut prev = 0i32;
        for &(cx, cz) in &positions {
            let dist = cx * cx + cz * cz;
            assert!(dist >= prev, "positions must be ordered by distance");
            prev = dist;
        }
        for cx in -2..=2 {
            for cz in -2..=2 {
                assert!(positions.contains(&(cx, cz)));
            }
        }
    }

    fn test_tile_row(cx: i32, cz: i32, version: i64) -> MapTileRow {
        MapTileRow {
            dim: "minecraft:overworld".into(),
            cx,
            cz,
            version,
            updated_at: 100,
            render_version: RENDER_VERSION,
            colors: vec![7u8; 1024],
            heights: vec![0i16; 256],
        }
    }

    #[test]
    fn tiles_window_etag_changes_only_when_window_tiles_change() {
        let a = vec![test_tile_row(0, 0, 1), test_tile_row(1, 0, 1)];
        let a2 = a.clone();
        let b = vec![test_tile_row(0, 0, 2), test_tile_row(1, 0, 1)];
        let e1 = tiles_window_etag("minecraft:overworld", &a);
        let e2 = tiles_window_etag("minecraft:overworld", &a2);
        let e3 = tiles_window_etag("minecraft:overworld", &b);
        assert_eq!(e1, e2, "etag must be deterministic");
        assert_ne!(e1, e3, "etag must change when a tile in the window changes");
        // Other-dimension window with same tiles has a distinct etag.
        assert_ne!(e1, tiles_window_etag("minecraft:the_nether", &a));
    }

    #[test]
    fn encode_tiles_binary_layout_is_compact_and_complete() {
        let rows = vec![test_tile_row(3, -4, 9), test_tile_row(-1, 2, 5)];
        let bytes = encode_tiles_binary(&rows);
        assert_eq!(&bytes[0..4], b"OVMT");
        assert_eq!(
            u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
            2
        );
        assert_eq!(bytes.len(), 8 + rows.len() * 1040);
        // First tile header.
        assert_eq!(
            i32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]),
            3
        );
        assert_eq!(
            i32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]),
            -4
        );
        assert_eq!(
            i64::from_le_bytes([
                bytes[16], bytes[17], bytes[18], bytes[19], bytes[20], bytes[21], bytes[22],
                bytes[23]
            ]),
            9
        );
        assert_eq!(&bytes[24..32], &[7u8; 8]);
    }

    #[test]
    fn tile_compression_roundtrips_raw_and_rle() {
        // Flat tile compresses well via RLE and roundtrips.
        let mut flat = vec![0u8; 1024];
        for px in flat.chunks_exact_mut(4) {
            px.copy_from_slice(&[10, 20, 30, 255]);
        }
        let compressed = compress_tile_rgba(&flat);
        assert_eq!(compressed[0], 1, "flat tile should use RLE");
        assert!(
            compressed.len() < 64,
            "flat tile should be compact, got {}",
            compressed.len()
        );
        assert_eq!(decompress_tile_rgba(&compressed).unwrap(), flat);
        // Noisy tile falls back to raw mode.
        let noisy: Vec<u8> = (0..1024).map(|i| (i * 7 % 251) as u8).collect();
        let compressed_noisy = compress_tile_rgba(&noisy);
        assert_eq!(compressed_noisy[0], 0);
        assert_eq!(decompress_tile_rgba(&compressed_noisy).unwrap(), noisy);
    }

    #[test]
    fn build_lod_tile_requires_all_children_and_preserves_real_colours() {
        let solid = |rgb: [u8; 3]| -> Vec<u8> {
            let mut v = vec![0u8; 1024];
            for px in v.chunks_exact_mut(4) {
                px.copy_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
            }
            v
        };
        let red = solid([200, 0, 0]);
        let green = solid([0, 200, 0]);
        let blue = solid([0, 0, 200]);
        let yellow = solid([200, 200, 0]);
        // Missing child -> no tile (kept LOD tiles are fully opaque; fallback covers gaps).
        assert!(
            build_lod_tile(
                [
                    Some(red.clone()),
                    None,
                    Some(blue.clone()),
                    Some(yellow.clone())
                ],
                1
            )
            .is_none()
        );
        let out = build_lod_tile([Some(red), Some(green), Some(blue), Some(yellow)], 1).unwrap();
        let px = |x: usize, y: usize, data: &[u8]| -> [u8; 4] {
            let o = (x + y * 16) * 4;
            [data[o], data[o + 1], data[o + 2], data[o + 3]]
        };
        assert_eq!(px(1, 1, &out), [200, 0, 0, 255]);
        assert_eq!(px(10, 1, &out), [0, 200, 0, 255]);
        assert_eq!(px(1, 10, &out), [0, 0, 200, 255]);
        assert_eq!(px(10, 10, &out), [200, 200, 0, 255]);
        // Mixed 2x2 block (2 red land + 2 blue water): z1 medoid keeps a real sample.
        let mut mixed = vec![0u8; 1024];
        for y in 0..16usize {
            for x in 0..16usize {
                let o = (x + y * 16) * 4;
                let c = if (x + y) % 2 == 0 {
                    [200u8, 0, 0, 255]
                } else {
                    [0u8, 0, 200, 255]
                };
                mixed[o..o + 4].copy_from_slice(&c);
            }
        }
        let out1 = build_lod_tile(
            [
                Some(mixed.clone()),
                Some(mixed.clone()),
                Some(mixed.clone()),
                Some(mixed.clone()),
            ],
            1,
        )
        .unwrap();
        let c1 = px(0, 0, &out1);
        assert_eq!(c1[3], 255);
        assert!(
            c1 == [200, 0, 0, 255] || c1 == [0, 0, 200, 255],
            "z1 medoid must be a real palette colour, got {:?}",
            c1
        );
        // Same block at z2: dominant-class aggregation (tie -> water) yields the blue class,
        // not a red/blue average and not a blend.
        let out2 = build_lod_tile(
            [
                Some(mixed.clone()),
                Some(mixed.clone()),
                Some(mixed.clone()),
                Some(mixed),
            ],
            2,
        )
        .unwrap();
        let c2 = px(0, 0, &out2);
        assert_eq!(c2, [0, 0, 200, 255]);
        assert!(is_water_pixel(c2));
    }

    #[test]
    fn build_lod_tile_z2_suppresses_isolated_land_noise_in_water() {
        // 3 water samples + 1 stone sample per 2x2 block: z2 keeps clean water, no grey ripple.
        let mut noisy_water = vec![0u8; 1024];
        for y in 0..16usize {
            for x in 0..16usize {
                let o = (x + y * 16) * 4;
                let c = if x == 0 && y == 0 {
                    [120u8, 120, 120, 255]
                } else {
                    [100u8, 170, 235, 255]
                };
                noisy_water[o..o + 4].copy_from_slice(&c);
            }
        }
        let out = build_lod_tile(
            [
                Some(noisy_water.clone()),
                Some(noisy_water.clone()),
                Some(noisy_water.clone()),
                Some(noisy_water),
            ],
            2,
        )
        .unwrap();
        let o = 0usize;
        assert_eq!(&out[o..o + 4], &[100u8, 170, 235, 255]);
        assert!(is_water_pixel([out[0], out[1], out[2], out[3]]));
    }

    #[test]
    fn lod_pyramid_reaches_z4_and_z5_with_opaque_pixels() {
        let mut tile = vec![0u8; 1024];
        for py in 0..16usize {
            for px in 0..16usize {
                let o = (px + py * 16) * 4;
                let c = if (px + py) % 3 == 0 {
                    [100u8, 170, 235, 255]
                } else {
                    [117u8, 153, 50, 255]
                };
                tile[o..o + 4].copy_from_slice(&c);
            }
        }
        for level in 1..=MAX_LOD_LEVEL {
            let child = Some(tile.clone());
            tile = build_lod_tile([child.clone(), child.clone(), child.clone(), child], level)
                .unwrap_or_else(|| panic!("z{level} tile must build from 4 children"));
            assert_eq!(tile.len(), 1024);
            assert!(
                tile.chunks_exact(4).all(|p| p[3] == 255),
                "z{level} tile must be opaque"
            );
        }
    }

    #[test]
    fn lod_window_etag_changes_with_level_and_tile_versions() {
        let e1 = lod_window_etag_entries("minecraft:overworld", 2, &[(1, 2, 3, 100)]);
        let e2 = lod_window_etag_entries("minecraft:overworld", 2, &[(1, 2, 3, 100)]);
        let e3 = lod_window_etag_entries("minecraft:overworld", 2, &[(1, 2, 4, 100)]);
        let e4 = lod_window_etag_entries("minecraft:overworld", 3, &[(1, 2, 3, 100)]);
        assert_eq!(e1, e2);
        assert_ne!(e1, e3);
        assert_ne!(e1, e4);
    }

    #[test]
    fn overlay_api_registers_updates_and_removes_markers_and_regions() {
        let api = OverloadAPI::new();
        api.register_map_marker_unchecked(MapMarker {
            id: "spawn".into(),
            layer: "system".into(),
            dim: "minecraft:overworld".into(),
            x: 10.0,
            y: 64.0,
            z: 20.0,
            label: "Спавн".into(),
            color: "#FFB300".into(),
            icon: "spawn".into(),
        });
        api.register_map_marker_unchecked(MapMarker {
            id: "warp:market".into(),
            layer: "warps".into(),
            dim: "minecraft:overworld".into(),
            x: 30.0,
            y: 70.0,
            z: -40.0,
            label: "market".into(),
            color: "#38BDF8".into(),
            icon: "warp".into(),
        });
        assert_eq!(api.map_markers().len(), 2);
        api.register_map_marker_unchecked(MapMarker {
            id: "spawn".into(),
            layer: "system".into(),
            dim: "minecraft:overworld".into(),
            x: 11.0,
            y: 65.0,
            z: 21.0,
            label: "Спавн".into(),
            color: "#FFB300".into(),
            icon: "spawn".into(),
        });
        assert_eq!(api.map_markers().len(), 2);
        assert_eq!(api.map_markers()[0].x, 11.0);
        api.register_map_region_unchecked(MapRegion {
            id: "clan:test".into(),
            layer: "clans".into(),
            dim: "minecraft:overworld".into(),
            name: "Тестовый клан".into(),
            chunks: vec![[5, -3], [6, -3]],
            polygon: Vec::new(),
            fill_color: "#22C55E33".into(),
            border_color: "#22C55E".into(),
            meta: json!({ "owner": "test" }),
        });
        let overlays = api_overlays_json(&api, Some("minecraft:overworld"), Some("clans"));
        assert_eq!(overlays["counts"]["regions"], 1);
        assert_eq!(overlays["regions"][0]["name"], "Тестовый клан");
        assert_eq!(overlays["markers"].as_array().map(Vec::len), Some(0));
        assert!(api.remove_map_marker_unchecked("warp:market"));
        assert!(!api.remove_map_marker_unchecked("warp:market"));
        assert!(api.remove_map_region_unchecked("clan:test"));
        assert!(api.map_regions().is_empty());
    }
}

/// `GET /api/v1/map/tile?dim=&cx=&cz=` payload.
pub(crate) fn api_tile_json(
    api: &OverloadAPI,
    dim: &str,
    cx: i32,
    cz: i32,
) -> Result<Value, String> {
    if !is_enabled() {
        return Err("map is disabled".into());
    }
    let db = api.storage_service().map_err(|error| error.to_string())?;
    let tile = db
        .map_tile(dim, cx, cz)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("map tile {dim} ({cx}, {cz}) not found"))?;
    Ok(json!({
        "dim": tile.dim,
        "cx": tile.cx,
        "cz": tile.cz,
        "version": tile.version,
        "updated_at": tile.updated_at,
        "size": 16,
        "format": "rgba8_x_fastest+height_i16",
        "colors_hex": colors_hex(&tile.colors),
        "heights": tile.heights
    }))
}

/// `GET /api/meta` payload of the embedded read-only web map.
pub(crate) fn web_meta_json(api: &OverloadAPI) -> Value {
    let mut meta = api_meta_json(api);
    let (enabled, refresh_seconds) = {
        let state = state();
        (
            state.config.enabled,
            state.config.web.refresh_seconds.clamp(1, 300),
        )
    };
    let revision = if enabled {
        api.storage_service().ok().and_then(|db| {
            let (count, version_sum) = db.map_tiles_revision().ok()?;
            let (lod_count, lod_sum) = db.map_lod_revision().unwrap_or((0, 0));
            Some((count + lod_count, version_sum + lod_sum))
        })
    } else {
        None
    };
    let Some(object) = meta.as_object_mut() else {
        return meta;
    };
    let mut dims: Vec<String> = object
        .get("dimensions")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    if dims.is_empty() {
        dims.push("minecraft:overworld".into());
    }
    object.insert("dimensions".into(), json!(dims));
    object.insert("refresh_seconds".into(), json!(refresh_seconds));
    object.insert(
        "revision".into(),
        json!(
            revision
                .map(|(count, version_sum)| format!("{count}:{version_sum}"))
                .unwrap_or_else(|| "0:0".into())
        ),
    );
    meta
}

fn load_tiles_window(
    api: &OverloadAPI,
    dim: &str,
    min_cx: i32,
    max_cx: i32,
    min_cz: i32,
    max_cz: i32,
) -> Result<Vec<MapTileRow>, String> {
    let width = i64::from(max_cx) - i64::from(min_cx) + 1;
    let height = i64::from(max_cz) - i64::from(min_cz) + 1;
    if width <= 0 || height <= 0 {
        return Err("invalid tile window".into());
    }
    let limit = (width * height).clamp(1, 4096) as u32;
    let db = api.storage_service().map_err(|error| error.to_string())?;
    db.map_tiles_in_window(dim, min_cx, max_cx, min_cz, max_cz, limit)
        .map_err(|error| error.to_string())
}

/// `GET /api/tiles` JSON payload of the embedded web map (batch window, max 64x64 chunks)
/// together with a window-specific ETag.
pub(crate) fn web_tiles_json(
    api: &OverloadAPI,
    dim: &str,
    min_cx: i32,
    max_cx: i32,
    min_cz: i32,
    max_cz: i32,
) -> Result<(Value, String), String> {
    if !is_enabled() {
        return Err("map is disabled".into());
    }
    let rows = load_tiles_window(api, dim, min_cx, max_cx, min_cz, max_cz)?;
    let etag = tiles_window_etag(dim, &rows);
    let tiles: Vec<Value> = rows
        .iter()
        .map(|tile| {
            json!({
                "cx": tile.cx,
                "cz": tile.cz,
                "version": tile.version,
                "updated_at": tile.updated_at,
                "colors_hex": colors_hex(&tile.colors),
                "heights": tile.heights
            })
        })
        .collect();
    let payload = json!({
        "dim": dim,
        "window": {
            "min_cx": min_cx,
            "max_cx": max_cx,
            "min_cz": min_cz,
            "max_cz": max_cz
        },
        "count": tiles.len(),
        "size": 16,
        "format": "rgba8_x_fastest+height_i16",
        "tiles": tiles
    });
    Ok((payload, etag))
}

/// `GET /api/tiles?format=bin` compact binary payload + window-specific ETag.
pub(crate) fn web_tiles_binary(
    api: &OverloadAPI,
    dim: &str,
    min_cx: i32,
    max_cx: i32,
    min_cz: i32,
    max_cz: i32,
) -> Result<(Vec<u8>, String), String> {
    if !is_enabled() {
        return Err("map is disabled".into());
    }
    let rows = load_tiles_window(api, dim, min_cx, max_cx, min_cz, max_cz)?;
    let etag = tiles_window_etag(dim, &rows);
    Ok((encode_tiles_binary(&rows), etag))
}

/// `GET /api/v2/tiles?format=bin` batch of tiles at pyramid level `z` (0 = base chunks,
/// 1..3 = LOD). Returns binary `OVW2` payload and a window-specific ETag.
pub(crate) fn web_lod_tiles_binary(
    api: &OverloadAPI,
    dim: &str,
    z: i32,
    min_x: i32,
    max_x: i32,
    min_y: i32,
    max_y: i32,
) -> Result<(Vec<u8>, String), String> {
    if !is_enabled() {
        return Err("map is disabled".into());
    }
    let width = i64::from(max_x) - i64::from(min_x) + 1;
    let height = i64::from(max_y) - i64::from(min_y) + 1;
    if width <= 0 || height <= 0 {
        return Err("invalid tile window".into());
    }
    if !(0..=MAX_LOD_LEVEL).contains(&z) {
        return Err("invalid LOD level".into());
    }
    let limit = (width * height).clamp(1, 4096) as u32;
    let db = api.storage_service().map_err(|error| error.to_string())?;
    let mut entries = Vec::new();
    let mut tiles = Vec::new();
    if z == 0 {
        let rows = db
            .map_tiles_in_window(dim, min_x, max_x, min_y, max_y, limit)
            .map_err(|error| error.to_string())?;
        for row in rows {
            entries.push((row.cx, row.cz, row.version, row.updated_at));
            let mut data = Vec::with_capacity(1025);
            data.push(0);
            let mut colors = [0u8; 1024];
            let len = row.colors.len().min(1024);
            colors[..len].copy_from_slice(&row.colors[..len]);
            data.extend_from_slice(&colors);
            tiles.push((row.cx, row.cz, row.version, data));
        }
    } else {
        let raw_rows = db
            .map_lod_tiles_in_window(dim, z, min_x, max_x, min_y, max_y, limit)
            .map_err(|error| error.to_string())?;
        // Skip tiles rendered by an older pipeline; they are rebuilt below on demand.
        let rows: Vec<_> = raw_rows
            .into_iter()
            .filter(|row| row.render_version >= RENDER_VERSION)
            .collect();
        let present: std::collections::HashSet<(i32, i32)> =
            rows.iter().map(|r| (r.x, r.y)).collect();
        let mut on_demand = 0usize;
        const ON_DEMAND_BUDGET: usize = 96;
        for ty in min_y..=max_y {
            for tx in min_x..=max_x {
                if present.contains(&(tx, ty)) || on_demand >= ON_DEMAND_BUDGET {
                    continue;
                }
                if let Ok(true) = db.map_has_base_in_tile(dim, z, tx, ty) {
                    on_demand += 1;
                    let _ = ensure_lod_tile(&db, dim, z, tx, ty);
                }
            }
        }
        let rows: Vec<_> = if on_demand > 0 {
            db.map_lod_tiles_in_window(dim, z, min_x, max_x, min_y, max_y, limit)
                .map_err(|error| error.to_string())?
                .into_iter()
                .filter(|row| row.render_version >= RENDER_VERSION)
                .collect()
        } else {
            rows
        };
        for row in rows {
            entries.push((row.x, row.y, row.version, row.updated_at));
            tiles.push((row.x, row.y, row.version, row.colors));
        }
    }
    let etag = lod_window_etag_entries(dim, z, &entries);
    Ok((encode_lod_batch(z, &tiles), etag))
}

/// `GET /api/tile?dim=&z=&x=&y=` single tile binary payload + per-tile ETag.
pub(crate) fn web_lod_tile_binary(
    api: &OverloadAPI,
    dim: &str,
    z: i32,
    x: i32,
    y: i32,
) -> Result<Option<(Vec<u8>, String)>, String> {
    if !is_enabled() {
        return Err("map is disabled".into());
    }
    if !(0..=MAX_LOD_LEVEL).contains(&z) {
        return Err("invalid LOD level".into());
    }
    let db = api.storage_service().map_err(|error| error.to_string())?;
    let (version, updated_at, data) = if z == 0 {
        let Some(row) = db.map_tile(dim, x, y).map_err(|error| error.to_string())? else {
            return Ok(None);
        };
        let mut data = Vec::with_capacity(1025);
        data.push(0);
        let mut colors = [0u8; 1024];
        let len = row.colors.len().min(1024);
        colors[..len].copy_from_slice(&row.colors[..len]);
        data.extend_from_slice(&colors);
        (row.version, row.updated_at, data)
    } else {
        let fresh = db
            .map_lod_tile(dim, z, x, y)
            .map_err(|error| error.to_string())?
            .filter(|row| row.render_version >= RENDER_VERSION);
        let row = match fresh {
            Some(row) => row,
            None => {
                let _ = ensure_lod_tile(&db, dim, z, x, y);
                let Some(row) = db
                    .map_lod_tile(dim, z, x, y)
                    .map_err(|error| error.to_string())?
                    .filter(|row| row.render_version >= RENDER_VERSION)
                else {
                    return Ok(None);
                };
                row
            }
        };
        (row.version, row.updated_at, row.colors)
    };
    let etag = lod_window_etag_entries(dim, z, &[(x, y, version, updated_at)]);
    // Container: magic "OVT2", u8 z, i32 x, i32 y, i64 version, u32 len, data.
    let mut out = Vec::with_capacity(24 + data.len());
    out.extend_from_slice(b"OVT2");
    out.push(z as u8);
    out.extend_from_slice(&x.to_le_bytes());
    out.extend_from_slice(&y.to_le_bytes());
    out.extend_from_slice(&version.to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&data);
    Ok(Some((out, etag)))
}
