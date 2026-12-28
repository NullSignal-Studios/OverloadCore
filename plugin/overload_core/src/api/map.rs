//! Map overlay registry types shared through [`crate::api::OverloadAPI`].

use serde::{Deserialize, Serialize};

/// A point marker published on the 2D map (`system`, `warps`, future `clans`, `nations`, ...).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MapMarker {
    pub id: String,
    /// Overlay layer (`system`, `warps`, `clans`, `nations`, ...).
    pub layer: String,
    /// Dimension id (`minecraft:overworld`, `minecraft:the_nether`, ...).
    pub dim: String,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub label: String,
    /// Hex color (`#RRGGBB`).
    pub color: String,
    /// String icon key (`spawn`, `warp`, `dot`, ...).
    pub icon: String,
}

/// A region (clan/country/claim boundary) published on the 2D map. `chunks` lists chunk
/// coordinates `[cx, cz]`; `polygon` is an optional block-coordinate outline `[x, z]`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MapRegion {
    pub id: String,
    pub layer: String,
    pub dim: String,
    pub name: String,
    #[serde(default)]
    pub chunks: Vec<[i32; 2]>,
    #[serde(default)]
    pub polygon: Vec<[i32; 2]>,
    pub fill_color: String,
    pub border_color: String,
    #[serde(default)]
    pub meta: serde_json::Value,
}
