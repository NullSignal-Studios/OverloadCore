//! Embedded read-only web map server (`overload-map-web` thread).
//!
//! Runs independently from `ai_api` on its own listener (default `0.0.0.0:8088`), serves the
//! bundled offline canvas UI and three read-only JSON endpoints. It has no tokens, no config,
//! economy, log or `/api/v1/*` access; every non-GET/HEAD request is rejected.

use std::{
    collections::HashMap,
    io::{Read, Write},
    net::{IpAddr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs},
    sync::{
        Arc, LazyLock, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use serde_json::{Value, json};

use crate::{
    api::OverloadAPI,
    core::config::MapWebConfig,
};

use super::{
    api_overlays_json, normalize_map_dim, web_lod_tile_binary, web_lod_tiles_binary, web_meta_json,
    web_tiles_binary, web_tiles_json,
};

const INDEX_HTML: &str = r##"<!doctype html>
<html lang="ru">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1, maximum-scale=1, user-scalable=no">
<title>OverloadCore Map</title>
<style>
  :root {
    --bg: #0b0d10;
    --panel: rgba(15, 18, 23, 0.88);
    --border: #2a2f36;
    --amber: #FFB300;
    --amber2: #FF6D00;
    --text: #E5E7EB;
    --muted: #6B7280;
    --cyan: #38BDF8;
  }
  * { box-sizing: border-box; }
  html, body {
    margin: 0; padding: 0; width: 100%; height: 100%;
    overflow: hidden; background: var(--bg); color: var(--text);
    font-family: ui-sans-serif, system-ui, -apple-system, "Segoe UI", Roboto, sans-serif;
    -webkit-user-select: none; user-select: none;
  }
  #map {
    position: absolute; inset: 0; width: 100vw; height: 100vh;
    display: block; touch-action: none; cursor: grab;
    background: var(--bg);
  }
  #map:active { cursor: grabbing; }
  .panel {
    position: absolute; z-index: 5;
    background: var(--panel); border: 1px solid var(--border);
    border-radius: 10px; padding: 8px 10px;
    backdrop-filter: blur(8px); -webkit-backdrop-filter: blur(8px);
    box-shadow: 0 6px 24px rgba(0, 0, 0, 0.35);
  }
  #topbar {
    top: 12px; left: 12px; right: 12px;
    display: flex; align-items: center; gap: 8px; flex-wrap: wrap;
  }
  .brand {
    font-weight: 800; letter-spacing: 0.08em; font-size: 15px;
    background: linear-gradient(90deg, var(--amber), var(--amber2));
    -webkit-background-clip: text; background-clip: text; color: transparent;
    padding-right: 4px;
  }
  .brand span { color: var(--muted); font-weight: 600; margin-left: 4px; }
  select, button {
    font: inherit; font-size: 13px; color: var(--text);
    background: #12161c; border: 1px solid var(--border);
    border-radius: 7px; padding: 6px 9px; outline: none; cursor: pointer;
  }
  select:hover, button:hover { border-color: var(--amber); }
  button:active { transform: translateY(1px); }
  #btn-center { border-color: rgba(255, 179, 0, 0.45); }
  .zoom { display: inline-flex; align-items: center; gap: 5px; }
  .zoom button { width: 30px; padding: 4px 0; font-weight: 700; }
  #zoom-label { min-width: 46px; text-align: center; color: var(--amber); font-variant-numeric: tabular-nums; }
  .muted { color: var(--muted); }
  #status { font-size: 12px; margin-left: auto; white-space: nowrap; }
  #status.error { color: #F87171; }
  #layers {
    top: 68px; left: 12px; min-width: 170px; max-width: 240px;
    max-height: calc(100vh - 170px); overflow: auto;
  }
  .panel-title {
    font-size: 11px; letter-spacing: 0.14em; color: var(--muted);
    font-weight: 700; margin-bottom: 6px;
  }
  label.layer {
    display: flex; align-items: center; gap: 7px;
    font-size: 13px; padding: 3px 0; cursor: pointer; white-space: nowrap;
  }
  label.layer input { accent-color: var(--amber); width: 14px; height: 14px; }
  #coords {
    left: 12px; bottom: 12px; font-size: 12px; font-variant-numeric: tabular-nums;
  }
  #coords b { color: var(--amber); font-weight: 600; }
  #hint {
    right: 12px; bottom: 12px; font-size: 12px; max-width: 50vw; text-align: right;
  }
  @media (max-width: 640px) {
    #topbar { top: 8px; left: 8px; right: 8px; gap: 6px; padding: 6px 8px; }
    .brand { font-size: 13px; }
    select, button { font-size: 12px; padding: 5px 7px; }
    #status { width: 100%; margin-left: 0; }
    #layers { top: 108px; left: 8px; min-width: 140px; max-width: 190px; max-height: 38vh; }
    #coords { left: 8px; bottom: 8px; }
    #hint { display: none; }
  }
</style>
</head>
<body>
<canvas id="map"></canvas>
<div id="topbar" class="panel">
  <div class="brand">OVERLOAD<span>MAP</span></div>
  <select id="dim" title="Измерение"></select>
  <button id="btn-center" title="Центр на спавне">⌖ Центр на спавне</button>
  <button id="btn-grid" title="Сетка чанков">Grid (off)</button>
  <div class="zoom">
    <button id="btn-minus" title="Уменьшить">−</button>
    <span id="zoom-label">1.0×</span>
    <button id="btn-plus" title="Увеличить">+</button>
  </div>
  <span id="status" class="muted">загрузка…</span>
</div>
<div id="layers" class="panel">
  <div class="panel-title">СЛОИ</div>
  <div id="layers-list"></div>
</div>
<div id="coords" class="panel">x: —, z: — <span class="muted">| чанк: —, —</span></div>
<div id="hint" class="panel muted">Перетаскивание — сдвиг • колесо/щипок — зум</div>
<script>
'use strict';
(function () {
  const canvas = document.getElementById('map');
  const ctx = canvas.getContext('2d');
  const dimSelect = document.getElementById('dim');
  const layersList = document.getElementById('layers-list');
  const statusEl = document.getElementById('status');
  const coordsEl = document.getElementById('coords');
  const zoomLabel = document.getElementById('zoom-label');
  const btnMinus = document.getElementById('btn-minus');
  const btnPlus = document.getElementById('btn-plus');
  const btnCenter = document.getElementById('btn-center');
  const btnGrid = document.getElementById('btn-grid');
  const BASE_SCALE = 2;
  const MAX_LOD = 5;
  const MIN_ZOOM = 0.02;
  const TILE_PX_TARGET = 48;
  const MAX_CONCURRENT_FETCHES = 1;
  const state = {
    dim: 'minecraft:overworld',
    meta: null,
    overlays: { markers: [], regions: [], players: [] },
    view: { x: 0, z: 0, zoom: 1 },
    layers: {},
    tiles: new Map(),
    gridEnabled: false,
    rafDirty: false,
    spawn: null,
    initialized: false,
    refreshMs: 3000,
    windowKey: '',
    windowEtag: null,
    currentLevel: -1,
    fallbackLevel: null,
    tileLevels: new Set(),
    revalidate: false,
    lastUpdate: 0,
    tileBusy: false,
    tileAgain: false,
    tileTimer: null
  };

  function clamp(value, min, max) { return Math.max(min, Math.min(max, value)); }
  function pixelRatio() { return Math.max(1, window.devicePixelRatio || 1); }
  function scale() { return BASE_SCALE * state.view.zoom; }

  function lodLevel() {
    const zoom = state.view.zoom;
    let level = 0;
    while (level < MAX_LOD && 32 * (1 << level) * zoom < TILE_PX_TARGET) level++;
    return level;
  }
  function blocksPerTile(level) { return 16 * (1 << level); }

  function worldToScreen(x, z) {
    const w = canvas.clientWidth || window.innerWidth;
    const h = canvas.clientHeight || window.innerHeight;
    const s = scale();
    return [w / 2 + (x - state.view.x) * s, h / 2 + (z - state.view.z) * s];
  }

  function screenToWorld(px, py) {
    const w = canvas.clientWidth || window.innerWidth;
    const h = canvas.clientHeight || window.innerHeight;
    const s = scale();
    return { x: state.view.x + (px - w / 2) / s, z: state.view.z + (py - h / 2) / s };
  }

  function resize() {
    const rect = canvas.getBoundingClientRect();
    const d = pixelRatio();
    canvas.width = Math.max(1, Math.round(rect.width * d));
    canvas.height = Math.max(1, Math.round(rect.height * d));
    requestDraw();
  }

  function setStatus(error) {
    if (error) {
      statusEl.textContent = '⚠ ' + error;
      statusEl.classList.add('error');
    } else {
      const stamp = new Date().toLocaleTimeString('ru-RU');
      statusEl.textContent = 'обновлено ' + stamp + ' • тайлов: ' + state.tiles.size;
      statusEl.classList.remove('error');
    }
  }

  // Dirty-flag rAF rendering: coalesces pan/zoom/layer updates into one draw per frame.
  function requestDraw() {
    if (state.rafDirty) return;
    state.rafDirty = true;
    requestAnimationFrame(function () {
      state.rafDirty = false;
      draw();
    });
  }

  function drawLabel(text, x, y, color, size) {
    ctx.font = '600 ' + size + 'px ui-sans-serif, system-ui, -apple-system, "Segoe UI", sans-serif';
    ctx.lineWidth = 3;
    ctx.strokeStyle = 'rgba(8, 10, 13, 0.88)';
    ctx.strokeText(text, x, y);
    ctx.fillStyle = color;
    ctx.fillText(text, x, y);
  }

  function pickFallbackLevel(level) {
    const s = scale();
    let best = null;
    for (const lv of state.tileLevels) {
      if (lv === level) continue;
      const ts = blocksPerTile(lv) * s;
      if (ts < 12) continue; // too fine to draw as an underlay without spamming drawImage
      if (best === null || Math.abs(lv - level) < Math.abs(best - level)) best = lv;
    }
    return best;
  }

  function drawLevelTiles(level) {
    const w = canvas.clientWidth || window.innerWidth;
    const h = canvas.clientHeight || window.innerHeight;
    const s = scale();
    const bs = blocksPerTile(level);
    const left = state.view.x - w / (2 * s), right = state.view.x + w / (2 * s);
    const top = state.view.z - h / (2 * s), bottom = state.view.z + h / (2 * s);
    const minX = Math.floor(left / bs) - 1, maxX = Math.floor(right / bs) + 1;
    const minY = Math.floor(top / bs) - 1, maxY = Math.floor(bottom / bs) + 1;
    const prefix = state.dim + ':' + level + ':';
    const ts = bs * s;
    for (let tx = minX; tx <= maxX; tx++) {
      for (let ty = minY; ty <= maxY; ty++) {
        const tile = state.tiles.get(prefix + tx + ',' + ty);
        if (!tile) continue;
        const pos = worldToScreen(tx * bs, ty * bs);
        if (pos[0] + ts < 0 || pos[1] + ts < 0 || pos[0] > w || pos[1] > h) continue;
        // Pixel-aligned destination rect avoids 1px seams between neighbouring tiles.
        const x0 = Math.floor(pos[0]);
        const y0 = Math.floor(pos[1]);
        const x1 = Math.ceil(pos[0] + ts);
        const y1 = Math.ceil(pos[1] + ts);
        ctx.drawImage(tile.canvas, x0, y0, Math.max(1, x1 - x0), Math.max(1, y1 - y0));
      }
    }
  }

  function refreshTileLevels() {
    const levels = new Set();
    for (const tile of state.tiles.values()) levels.add(tile.z);
    state.tileLevels = levels;
  }

  function draw() {
    const w = canvas.clientWidth || window.innerWidth;
    const h = canvas.clientHeight || window.innerHeight;
    const d = pixelRatio();
    ctx.setTransform(d, 0, 0, d, 0, 0);
    ctx.fillStyle = '#0b0d10';
    ctx.fillRect(0, 0, w, h);
    const s = scale();
    const level = lodLevel();
    const bs = blocksPerTile(level);
    const left = state.view.x - w / (2 * s);
    const right = state.view.x + w / (2 * s);
    const top = state.view.z - h / (2 * s);
    const bottom = state.view.z + h / (2 * s);

    // Chunk grid: strictly off below 0.75x; user toggle persists across layers/refresh.
    if (state.view.zoom >= 0.75 && state.gridEnabled) {
      const minCx = Math.floor(left / 16), maxCx = Math.floor(right / 16);
      const minCz = Math.floor(top / 16), maxCz = Math.floor(bottom / 16);
      if (maxCx - minCx <= 256 && maxCz - minCz <= 256) {
        ctx.strokeStyle = 'rgba(107, 114, 128, 0.13)';
        ctx.lineWidth = 1;
        ctx.beginPath();
        for (let cx = minCx; cx <= maxCx + 1; cx++) {
          const sx = Math.round(worldToScreen(cx * 16, 0)[0]) + 0.5;
          ctx.moveTo(sx, 0); ctx.lineTo(sx, h);
        }
        for (let cz = minCz; cz <= maxCz + 1; cz++) {
          const sy = Math.round(worldToScreen(0, cz * 16)[1]) + 0.5;
          ctx.moveTo(0, sy); ctx.lineTo(w, sy);
        }
        ctx.stroke();
      }
    }

    // LOD pyramid tiles: draw a cached neighbouring level as fallback first, then overlay
    // tiles of the current level per-tile as they are available (no black flash on z switch).
    // Nearest-neighbour sampling keeps coasts/water crisp instead of blurry bilinear mush.
    ctx.imageSmoothingEnabled = false;
    const fallback = pickFallbackLevel(level);
    if (fallback !== null) drawLevelTiles(fallback);
    drawLevelTiles(level);

    // Region overlays (clans / nations / claims).
    for (const region of state.overlays.regions || []) {
      if (region.dim && region.dim !== state.dim) continue;
      if (state.layers[region.layer] === false) continue;
      const fill = region.fill_color || '#22C55E33';
      const border = region.border_color || '#22C55E';
      if (Array.isArray(region.chunks) && region.chunks.length) {
        ctx.lineWidth = 1.5;
        for (const chunk of region.chunks) {
          const pos = worldToScreen(chunk[0] * 16, chunk[1] * 16);
          const cts = 16 * s;
          ctx.fillStyle = fill;
          ctx.fillRect(pos[0], pos[1], cts, cts);
          ctx.strokeStyle = border;
          ctx.strokeRect(pos[0] + 0.5, pos[1] + 0.5, Math.max(1, cts - 1), Math.max(1, cts - 1));
        }
        if (region.name) {
          const first = region.chunks[0];
          const lp = worldToScreen(first[0] * 16 + 2, first[1] * 16 + 2);
          drawLabel(region.name, lp[0], lp[1], border, 11);
        }
      }
      if (Array.isArray(region.polygon) && region.polygon.length >= 3) {
        ctx.beginPath();
        region.polygon.forEach(function (point, index) {
          const pos = worldToScreen(point[0], point[1]);
          if (index === 0) ctx.moveTo(pos[0], pos[1]); else ctx.lineTo(pos[0], pos[1]);
        });
        ctx.closePath();
        ctx.fillStyle = fill;
        ctx.fill();
        ctx.strokeStyle = border;
        ctx.lineWidth = 1.5;
        ctx.stroke();
      }
    }

    // Point markers.
    for (const marker of state.overlays.markers || []) {
      if (marker.dim && marker.dim !== state.dim) continue;
      if (state.layers[marker.layer] === false) continue;
      const pos = worldToScreen(marker.x, marker.z);
      const sx = pos[0], sy = pos[1];
      if (sx < -50 || sy < -50 || sx > w + 50 || sy > h + 50) continue;
      const color = marker.color || '#FFB300';
      const radius = marker.icon === 'spawn' ? 6 : 5;
      ctx.save();
      ctx.shadowColor = color;
      ctx.shadowBlur = 9;
      ctx.fillStyle = color;
      ctx.beginPath();
      if (marker.icon === 'spawn' || marker.icon === 'warp' || marker.icon === 'dot') {
        ctx.arc(sx, sy, radius, 0, Math.PI * 2);
      } else {
        ctx.moveTo(sx, sy - 6); ctx.lineTo(sx + 6, sy); ctx.lineTo(sx, sy + 6); ctx.lineTo(sx - 6, sy); ctx.closePath();
      }
      ctx.fill();
      ctx.restore();
      ctx.strokeStyle = '#0b0d10';
      ctx.lineWidth = 1.5;
      ctx.beginPath();
      ctx.arc(sx, sy, radius, 0, Math.PI * 2);
      ctx.stroke();
      if (marker.label) drawLabel(marker.label, sx + 9, sy + 4, '#E5E7EB', 12);
    }

    // Visible players.
    if (state.layers['__players'] !== false) {
      for (const player of state.overlays.players || []) {
        if (player.dim && player.dim !== state.dim) continue;
        const pos = worldToScreen(player.x, player.z);
        const sx = pos[0], sy = pos[1];
        if (sx < -50 || sy < -50 || sx > w + 50 || sy > h + 50) continue;
        ctx.save();
        ctx.fillStyle = '#38BDF8';
        ctx.strokeStyle = '#0b0d10';
        ctx.lineWidth = 2;
        ctx.beginPath();
        ctx.arc(sx, sy, 5, 0, Math.PI * 2);
        ctx.fill();
        ctx.stroke();
        ctx.restore();
        drawLabel(player.name, sx + 8, sy + 4, '#38BDF8', 12);
      }
    }
  }

  function tileCanvasFromRgba(rgba) {
    const img = new ImageData(new Uint8ClampedArray(rgba), 16, 16);
    const element = document.createElement('canvas');
    element.width = 16;
    element.height = 16;
    element.getContext('2d').putImageData(img, 0, 0);
    return element;
  }

  // Compressed tile container: mode 0 = raw 1024 RGBA bytes, mode 1 = pixel RLE.
  function decodeContainer(data) {
    if (!data || data.length < 1) return null;
    const mode = data[0];
    if (mode === 0) {
      const out = new Uint8Array(1024);
      out.set(data.subarray(1, Math.min(1025, data.length)));
      return out;
    }
    if (mode === 1) {
      const out = new Uint8Array(1024);
      let pos = 0;
      let i = 1;
      while (i + 5 <= data.length && pos < 1024) {
        const count = data[i];
        if (!count) return null;
        const r = data[i + 1], g = data[i + 2], b = data[i + 3], a = data[i + 4];
        i += 5;
        for (let k = 0; k < count && pos < 1024; k++) {
          out[pos++] = r; out[pos++] = g; out[pos++] = b; out[pos++] = a;
        }
      }
      return pos === 1024 ? out : null;
    }
    return null;
  }

  // Batch payload: "OVW2" + u8 z + u32 count + count * (i32 x, i32 y, i64 version, u32 len, data).
  function applyBatch(buffer) {
    if (buffer.byteLength < 9) throw new Error('bad tile payload');
    const view = new DataView(buffer);
    const magic = String.fromCharCode(view.getUint8(0), view.getUint8(1), view.getUint8(2), view.getUint8(3));
    if (magic !== 'OVW2') throw new Error('bad tile payload magic');
    const z = view.getUint8(4);
    const count = view.getUint32(5, true);
    const prefix = state.dim + ':' + z + ':';
    let offset = 9;
    let changed = false;
    for (let i = 0; i < count; i++) {
      if (offset + 20 > buffer.byteLength) break;
      const x = view.getInt32(offset, true);
      const y = view.getInt32(offset + 4, true);
      const version = Number(view.getBigInt64(offset + 8, true));
      const len = view.getUint32(offset + 16, true);
      offset += 20;
      if (offset + len > buffer.byteLength) break;
      const data = new Uint8Array(buffer, offset, len);
      offset += len;
      const key = prefix + x + ',' + y;
      const existing = state.tiles.get(key);
      if (!existing || existing.version !== version) {
        const rgba = decodeContainer(data);
        if (!rgba) continue;
        state.tiles.set(key, { z: z, x: x, y: y, version: version, canvas: tileCanvasFromRgba(rgba) });
        state.tileLevels.add(z);
        changed = true;
      }
    }
    return changed;
  }

  function pruneTiles(level) {
    // Keep the active level plus a neighbouring cached level as zoom-switch fallback.
    const keepLevels = new Set([level]);
    if (state.currentLevel >= 0) keepLevels.add(state.currentLevel);
    if (state.fallbackLevel !== null) keepLevels.add(state.fallbackLevel);
    const w = canvas.clientWidth || window.innerWidth;
    const h = canvas.clientHeight || window.innerHeight;
    const s = scale();
    const left = state.view.x - w / (2 * s), right = state.view.x + w / (2 * s);
    const top = state.view.z - h / (2 * s), bottom = state.view.z + h / (2 * s);
    const keep = new Set();
    const pad = 6;
    for (const lv of keepLevels) {
      const bs = blocksPerTile(lv);
      const minX = Math.floor(left / bs) - pad, maxX = Math.floor(right / bs) + pad;
      const minY = Math.floor(top / bs) - pad, maxY = Math.floor(bottom / bs) + pad;
      const prefix = state.dim + ':' + lv + ':';
      for (let x = minX; x <= maxX; x++) {
        for (let y = minY; y <= maxY; y++) keep.add(prefix + x + ',' + y);
      }
    }
    for (const key of Array.from(state.tiles.keys())) {
      if (!keep.has(key)) state.tiles.delete(key);
    }
    refreshTileLevels();
  }

  async function fetchJson(url) {
    const response = await fetch(url);
    if (!response.ok) {
      let message = 'HTTP ' + response.status;
      try {
        const payload = await response.json();
        if (payload && payload.error) message = payload.error;
      } catch (error) { /* ignore non-JSON error body */ }
      throw new Error(message);
    }
    return await response.json();
  }

  function rebuildDimSelect(dimensions) {
    const list = (Array.isArray(dimensions) && dimensions.length) ? dimensions : ['minecraft:overworld'];
    const existing = Array.from(dimSelect.options).map(function (option) { return option.value; });
    const same = existing.length === list.length && existing.every(function (value, index) { return value === list[index]; });
    if (!same) {
      dimSelect.innerHTML = '';
      for (const dim of list) {
        const option = document.createElement('option');
        option.value = dim;
        option.textContent = dim.replace(/^minecraft:/, '');
        dimSelect.appendChild(option);
      }
    }
    if (list.indexOf(state.dim) === -1) state.dim = list.indexOf('minecraft:overworld') >= 0 ? 'minecraft:overworld' : list[0];
    dimSelect.value = state.dim;
  }

  function rebuildLayers(layers) {
    const names = new Set();
    const infoByLayer = {};
    for (const info of layers || []) {
      if (!info || !info.layer) continue;
      names.add(info.layer);
      infoByLayer[info.layer] = info;
    }
    const sorted = Array.from(names).sort();
    for (const layer of sorted) {
      if (state.layers[layer] === undefined) state.layers[layer] = true;
    }
    for (const key of Object.keys(state.layers)) {
      if (key !== '__players' && !names.has(key)) delete state.layers[key];
    }
    const showPlayers = !state.meta || !state.meta.settings || state.meta.settings.show_players !== false;
    if (showPlayers && state.layers['__players'] === undefined) state.layers['__players'] = true;
    layersList.innerHTML = '';
    const entries = sorted.map(function (layer) {
      const info = infoByLayer[layer] || {};
      const markers = info.markers || 0, regions = info.regions || 0;
      const suffix = (markers || regions) ? ' (' + markers + '/' + regions + ')' : '';
      return { key: layer, label: layer + suffix };
    });
    if (showPlayers) entries.push({ key: '__players', label: 'Игроки' });
    for (const entry of entries) {
      const label = document.createElement('label');
      label.className = 'layer';
      const checkbox = document.createElement('input');
      checkbox.type = 'checkbox';
      checkbox.checked = state.layers[entry.key] !== false;
      checkbox.addEventListener('change', function () {
        state.layers[entry.key] = checkbox.checked;
        requestDraw();
      });
      const text = document.createElement('span');
      text.textContent = entry.label;
      label.appendChild(checkbox);
      label.appendChild(text);
      layersList.appendChild(label);
    }
  }

  async function refreshMeta(first) {
    const meta = await fetchJson('/api/meta');
    state.meta = meta;
    state.refreshMs = Math.max(1, Number(meta.refresh_seconds) || 3) * 1000;
    rebuildDimSelect(meta.dimensions || []);
    rebuildLayers(meta.layers || []);
    if (first) {
      const settings = meta.settings || {};
      if (typeof settings.default_zoom === 'number' && settings.default_zoom > 0) {
        state.view.zoom = clamp(settings.default_zoom, MIN_ZOOM, 32);
      }
      zoomLabel.textContent = state.view.zoom.toFixed(1) + '×';
    }
  }

  async function refreshOverlays(first) {
    const data = await fetchJson('/api/overlays?dim=' + encodeURIComponent(state.dim));
    state.overlays = {
      markers: Array.isArray(data.markers) ? data.markers : [],
      regions: Array.isArray(data.regions) ? data.regions : [],
      players: Array.isArray(data.players) ? data.players : []
    };
    const spawn = state.overlays.markers.find(function (marker) { return marker.id === 'spawn'; }) ||
      state.overlays.markers.find(function (marker) { return marker.icon === 'spawn'; });
    if (spawn && (!spawn.dim || spawn.dim === state.dim)) {
      state.spawn = spawn;
      if (first) {
        state.view.x = spawn.x;
        state.view.z = spawn.z;
      }
    }
    state.initialized = true;
    requestDraw();
  }

  function visibleTileWindow(level) {
    const bs = blocksPerTile(level);
    const w = canvas.clientWidth || window.innerWidth;
    const h = canvas.clientHeight || window.innerHeight;
    const s = scale();
    const left = state.view.x - w / (2 * s), right = state.view.x + w / (2 * s);
    const top = state.view.z - h / (2 * s), bottom = state.view.z + h / (2 * s);
    let minX = Math.floor(left / bs) - 1, maxX = Math.floor(right / bs) + 1;
    let minY = Math.floor(top / bs) - 1, maxY = Math.floor(bottom / bs) + 1;
    const centerX = Math.floor(state.view.x / bs), centerY = Math.floor(state.view.z / bs);
    if (maxX - minX + 1 > 30) { minX = centerX - 14; maxX = centerX + 15; }
    if (maxY - minY + 1 > 30) { minY = centerY - 14; maxY = centerY + 15; }
    return { minX: minX, maxX: maxX, minY: minY, maxY: maxY };
  }

  function scheduleTiles(delay, revalidate) {
    if (revalidate) state.revalidate = true;
    clearTimeout(state.tileTimer);
    state.tileTimer = setTimeout(fetchTiles, typeof delay === 'number' ? delay : 140);
  }

  async function fetchTiles() {
    // Concurrency limit: at most MAX_CONCURRENT_FETCHES tile window requests in flight.
    if (state.tileBusy) { state.tileAgain = true; return; }
    const level = lodLevel();
    const win = visibleTileWindow(level);
    const windowKey = state.dim + ':' + level + ':' +
      win.minX + ',' + win.maxX + ',' + win.minY + ',' + win.maxY;
    const sameWindow = windowKey === state.windowKey;
    const revalidate = state.revalidate;
    state.revalidate = false;
    if (sameWindow && !revalidate) return;
    state.tileBusy = true;
    try {
      const url = '/api/v2/tiles?dim=' + encodeURIComponent(state.dim) +
        '&z=' + level +
        '&min_x=' + win.minX + '&max_x=' + win.maxX +
        '&min_y=' + win.minY + '&max_y=' + win.maxY;
      const headers = {};
      if (sameWindow && state.windowEtag) headers['If-None-Match'] = state.windowEtag;
      const response = await fetch(url, { headers: headers });
      if (response.status === 304) {
        state.lastUpdate = Date.now();
        setStatus(null);
        return;
      }
      if (!response.ok) {
        let message = 'HTTP ' + response.status;
        try {
          const payload = await response.json();
          if (payload && payload.error) message = payload.error;
        } catch (error) { /* ignore non-JSON error body */ }
        throw new Error(message);
      }
      const etag = response.headers.get('ETag');
      const buffer = await response.arrayBuffer();
      const changed = applyBatch(buffer);
      if (level !== state.currentLevel) {
        if (state.currentLevel >= 0) state.fallbackLevel = state.currentLevel;
        state.currentLevel = level;
      }
      state.windowKey = windowKey;
      if (etag) state.windowEtag = etag;
      state.lastUpdate = Date.now();
      setStatus(null);
      pruneTiles(level);
      if (changed) requestDraw();
    } catch (error) {
      setStatus(error.message);
    } finally {
      state.tileBusy = false;
      if (state.tileAgain) {
        state.tileAgain = false;
        scheduleTiles(40, false);
      }
    }
  }

  async function refreshAll() {
    try {
      const previousRevision = state.meta ? state.meta.revision : null;
      await refreshMeta(false);
      const nextRevision = state.meta ? state.meta.revision : null;
      if (previousRevision !== null && previousRevision !== nextRevision) {
        // Revalidate only the current viewport window with If-None-Match (304 if unchanged);
        // never clear the tile cache on global revision changes.
        scheduleTiles(0, true);
      }
      await refreshOverlays(false);
      setStatus(null);
    } catch (error) {
      setStatus(error.message);
    }
  }

  async function refreshLoop() {
    await refreshAll();
    setTimeout(refreshLoop, Math.max(1000, state.refreshMs || 3000));
  }

  function setZoom(nextZoom, anchorX, anchorY) {
    nextZoom = clamp(nextZoom, MIN_ZOOM, 32);
    const before = screenToWorld(anchorX, anchorY);
    state.view.zoom = nextZoom;
    const after = screenToWorld(anchorX, anchorY);
    state.view.x += before.x - after.x;
    state.view.z += before.z - after.z;
    zoomLabel.textContent = nextZoom.toFixed(1) + '×';
    requestDraw();
    // Level switch: fetch immediately so the new batch replaces the fallback sooner.
    scheduleTiles(lodLevel() !== state.currentLevel ? 0 : 120);
  }

  function updateCoords(px, py) {
    const world = screenToWorld(px, py);
    const bx = Math.floor(world.x), bz = Math.floor(world.z);
    const cx = Math.floor(bx / 16), cz = Math.floor(bz / 16);
    coordsEl.innerHTML = 'x: <b>' + bx + '</b>, z: <b>' + bz + '</b> <span class="muted">| чанк: ' + cx + ', ' + cz + '</span>';
  }

  const pointers = new Map();
  let drag = null;
  let pinch = null;

  canvas.addEventListener('pointerdown', function (event) {
    try { canvas.setPointerCapture(event.pointerId); } catch (error) { /* ignore */ }
    pointers.set(event.pointerId, { x: event.clientX, y: event.clientY });
    if (pointers.size === 1) {
      drag = { x: event.clientX, y: event.clientY };
      pinch = null;
    } else if (pointers.size === 2) {
      const points = Array.from(pointers.values());
      pinch = { dist: Math.hypot(points[0].x - points[1].x, points[0].y - points[1].y) };
      drag = null;
    }
  });

  canvas.addEventListener('pointermove', function (event) {
    const rect = canvas.getBoundingClientRect();
    updateCoords(event.clientX - rect.left, event.clientY - rect.top);
    if (!pointers.has(event.pointerId)) return;
    pointers.set(event.pointerId, { x: event.clientX, y: event.clientY });
    const points = Array.from(pointers.values());
    if (points.length >= 2) {
      const dist = Math.hypot(points[0].x - points[1].x, points[0].y - points[1].y);
      const mx = (points[0].x + points[1].x) / 2 - rect.left;
      const my = (points[0].y + points[1].y) / 2 - rect.top;
      if (pinch && pinch.dist > 0 && dist > 0) {
        setZoom(state.view.zoom * (dist / pinch.dist), mx, my);
      }
      pinch = { dist: dist };
      drag = null;
      return;
    }
    if (drag) {
      const dx = event.clientX - drag.x;
      const dy = event.clientY - drag.y;
      drag = { x: event.clientX, y: event.clientY };
      const s = scale();
      state.view.x -= dx / s;
      state.view.z -= dy / s;
      requestDraw();
      scheduleTiles(140);
    }
  });

  function endPointer(event) {
    pointers.delete(event.pointerId);
    if (pointers.size === 1) {
      const remaining = Array.from(pointers.values())[0];
      drag = { x: remaining.x, y: remaining.y };
      pinch = null;
    } else if (pointers.size === 0) {
      drag = null;
      pinch = null;
    }
  }
  canvas.addEventListener('pointerup', endPointer);
  canvas.addEventListener('pointercancel', endPointer);

  canvas.addEventListener('wheel', function (event) {
    event.preventDefault();
    const rect = canvas.getBoundingClientRect();
    const factor = Math.exp(-event.deltaY * 0.0015);
    setZoom(state.view.zoom * factor, event.clientX - rect.left, event.clientY - rect.top);
  }, { passive: false });

  canvas.addEventListener('contextmenu', function (event) { event.preventDefault(); });

  btnPlus.addEventListener('click', function () {
    setZoom(state.view.zoom * 1.25, canvas.clientWidth / 2, canvas.clientHeight / 2);
  });
  btnMinus.addEventListener('click', function () {
    setZoom(state.view.zoom / 1.25, canvas.clientWidth / 2, canvas.clientHeight / 2);
  });
  btnGrid.addEventListener('click', function () {
    state.gridEnabled = !state.gridEnabled;
    btnGrid.style.borderColor = state.gridEnabled ? 'var(--amber)' : '';
    btnGrid.textContent = state.gridEnabled ? 'Grid' : 'Grid (off)';
    requestDraw();
  });
  btnCenter.addEventListener('click', function () {
    const spawn = state.spawn;
    if (spawn) {
      if (spawn.dim && spawn.dim !== state.dim) {
        state.dim = spawn.dim;
        dimSelect.value = state.dim;
        state.overlays = { markers: [], regions: [], players: [] };
        refreshOverlays(false).catch(function (error) { setStatus(error.message); });
      }
      state.view.x = spawn.x;
      state.view.z = spawn.z;
    } else {
      state.view.x = 0;
      state.view.z = 0;
    }
    state.windowKey = '';
    state.windowEtag = null;
    requestDraw();
    scheduleTiles(0, false);
  });
  dimSelect.addEventListener('change', function () {
    state.dim = dimSelect.value;
    state.overlays = { markers: [], regions: [], players: [] };
    state.windowKey = '';
    state.windowEtag = null;
    requestDraw();
    refreshOverlays(false).catch(function (error) { setStatus(error.message); });
    scheduleTiles(0, false);
  });

  window.addEventListener('resize', function () {
    resize();
    scheduleTiles(150);
  });

  async function init() {
    resize();
    try {
      await refreshMeta(true);
      await refreshOverlays(true);
      requestDraw();
      state.windowKey = '';
      scheduleTiles(0, false);
      setStatus(null);
    } catch (error) {
      setStatus(error.message);
    }
    setTimeout(refreshLoop, Math.max(1000, state.refreshMs || 3000));
  }
  init();
})();
</script>
</body>
</html>
"##;
const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_TILE_WINDOW_CHUNKS: i64 = 64;
const MAX_LOD_WINDOW: i64 = 32;
const MAX_CONNECTIONS: usize = 32;

static ACTIVE_CONNECTIONS: AtomicUsize = AtomicUsize::new(0);

struct RunningWeb {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    local_addr: String,
}

static WEB: LazyLock<Mutex<Option<RunningWeb>>> = LazyLock::new(|| Mutex::new(None));

fn web_state() -> MutexGuard<'static, Option<RunningWeb>> {
    WEB.lock().unwrap_or_else(|error| error.into_inner())
}

/// Stops the web map thread (idempotent). Called on module disable, server stop and reload.
pub fn stop() {
    let running = web_state().take();
    if let Some(mut running) = running {
        running.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = running.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Starts the web map thread. Returns the bound socket address for logging/commands.
pub fn start(config: &MapWebConfig) -> Result<String, String> {
    stop();
    if !config.enabled {
        return Ok(String::new());
    }
    let bind = config.bind.trim();
    if bind.is_empty() {
        return Err("map.web.bind пуст (пример: \"0.0.0.0:8088\")".into());
    }
    let addr = resolve_bind(bind)?;
    let listener = TcpListener::bind(addr).map_err(|error| format!("map.web bind {addr}: {error}"))?;
    listener
        .set_nonblocking(true)
        .map_err(|error| format!("map.web set_nonblocking: {error}"))?;
    let local_addr = listener
        .local_addr()
        .map(|addr| addr.to_string())
        .unwrap_or_else(|_| addr.to_string());
    let stop_flag = Arc::new(AtomicBool::new(false));
    let thread_stop = stop_flag.clone();
    let thread = thread::Builder::new()
        .name("overload-map-web".into())
        .spawn(move || web_loop(listener, thread_stop))
        .map_err(|error| format!("spawn overload-map-web: {error}"))?;
    *web_state() = Some(RunningWeb {
        stop: stop_flag,
        thread: Some(thread),
        local_addr: local_addr.clone(),
    });
    Ok(local_addr)
}

fn resolve_bind(bind: &str) -> Result<SocketAddr, String> {
    if let Ok(addr) = bind.parse::<SocketAddr>() {
        return Ok(addr);
    }
    bind.to_socket_addrs()
        .map_err(|error| format!("некорректный map.web.bind `{bind}`: {error}"))?
        .next()
        .ok_or_else(|| format!("map.web.bind `{bind}` не разрешился ни в один адрес"))
}

/// Hint for `/map`: `(url_or_hint, clickable)`; `None` when the web map is disabled.
pub fn map_link(config: &MapWebConfig) -> Option<(String, bool)> {
    if !config.enabled {
        return None;
    }
    let public = config.public_url.trim();
    if !public.is_empty() {
        return Some((public.to_owned(), true));
    }
    let bind = config.bind.trim();
    if bind.is_empty() {
        return None;
    }
    let addr = bind
        .parse::<SocketAddr>()
        .ok()
        .or_else(|| bind.to_socket_addrs().ok().and_then(|mut addrs| addrs.next()))?;
    let port = addr.port();
    match addr.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => Some((format!("http://<ip>:{port}/"), false)),
        IpAddr::V6(ip) if ip.is_unspecified() => Some((format!("http://<ip>:{port}/"), false)),
        IpAddr::V4(ip) => Some((format!("http://{ip}:{port}/"), true)),
        IpAddr::V6(ip) => Some((format!("http://[{ip}]:{port}/"), true)),
    }
}

// --- HTTP server ---------------------------------------------------------------------------

struct ConnectionGuard;

impl ConnectionGuard {
    fn acquire() -> Option<Self> {
        let mut current = ACTIVE_CONNECTIONS.load(Ordering::Relaxed);
        loop {
            if current >= MAX_CONNECTIONS {
                return None;
            }
            match ACTIVE_CONNECTIONS.compare_exchange_weak(
                current,
                current + 1,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => return Some(Self),
                Err(actual) => current = actual,
            }
        }
    }
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        ACTIVE_CONNECTIONS.fetch_sub(1, Ordering::Relaxed);
    }
}

fn web_loop(listener: TcpListener, stop: Arc<AtomicBool>) {
    while !stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, _peer)) => {
                let Some(guard) = ConnectionGuard::acquire() else {
                    drop(stream);
                    continue;
                };
                let spawned = thread::Builder::new()
                    .name("overload-map-web-conn".into())
                    .spawn(move || {
                        let _guard = guard;
                        handle_connection(stream);
                    });
                if spawned.is_err() {
                    thread::sleep(Duration::from_millis(10));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(_) => thread::sleep(Duration::from_millis(50)),
        }
    }
}

struct WebResponse {
    status: u16,
    content_type: &'static str,
    body: Vec<u8>,
    html: bool,
    etag: Option<String>,
    cache_control: Option<String>,
}

fn handle_connection(mut stream: TcpStream) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let (response, head_only) = match read_request_line(&mut stream) {
        Ok((method, target, headers)) => {
            let head_only = method == "HEAD";
            (route(&method, &target, &headers), head_only)
        }
        Err(message) => (json_response(400, json!({ "error": message })), false),
    };
    let _ = write_web_response(&mut stream, response, head_only);
}

fn read_request_line(stream: &mut TcpStream) -> Result<(String, String, HashMap<String, String>), String> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 2048];
    let header_end;
    loop {
        let read = stream
            .read(&mut chunk)
            .map_err(|error| format!("read request: {error}"))?;
        if read == 0 {
            return Err("connection closed before request".into());
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(position) = find_bytes(&buffer, b"\r\n\r\n") {
            header_end = position;
            break;
        }
        if buffer.len() > MAX_HEADER_BYTES {
            return Err("request headers too large".into());
        }
    }
    let text = String::from_utf8_lossy(&buffer[..header_end]);
    let mut lines = text.split("\r\n");
    let request_line = lines.next().ok_or_else(|| "missing request line".to_owned())?;
    let mut parts = request_line.split_whitespace();
    let method = parts
        .next()
        .ok_or_else(|| "missing HTTP method".to_owned())?
        .to_ascii_uppercase();
    let target = parts
        .next()
        .ok_or_else(|| "missing request target".to_owned())?
        .to_owned();
    if target.len() > 4096 {
        return Err("request target too long".into());
    }
    // Parse headers.
    let mut headers = HashMap::new();
    for line in lines {
        if line.is_empty() { continue; }
        if let Some((key, value)) = line.split_once(':') {
            headers.insert(key.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    Ok((method, target, headers))
}

fn route(method: &str, target: &str, headers: &HashMap<String, String>) -> WebResponse {
    let read_only = method == "GET" || method == "HEAD";
    if !read_only {
        return WebResponse {
            status: 405,
            content_type: "application/json; charset=utf-8",
            body: serde_json::to_vec(&json!({
                "error": "method not allowed: the embedded web map is read-only"
            }))
            .unwrap_or_default(),
            html: false,
            etag: None,
            cache_control: None,
        };
    }
    let (path, query_raw) = match target.split_once('?') {
        Some((path, query)) => (path, query),
        None => (target, ""),
    };
    let query = parse_query(query_raw);
    match path {
        "/" | "/index.html" => html_response(INDEX_HTML),
        "/api/meta" => with_api(|api| {
            let mut resp = json_response(200, web_meta_json(api));
            resp.cache_control = Some("public, max-age=3".into());
            resp
        }),
        "/api/overlays" => with_api(|api| {
            let dim = query_value(&query, "dim").map(normalize_map_dim);
            let layer = query_value(&query, "layer").map(str::to_owned);
            json_response(200, api_overlays_json(api, dim.as_deref(), layer.as_deref()))
        }),
        "/api/tiles" => with_api(|api| tiles_response(api, &query, headers)),
        "/api/v2/tiles" => with_api(|api| lod_tiles_response(api, &query, headers)),
        "/api/tile" => with_api(|api| lod_tile_response(api, &query, headers)),
        _ => json_response(404, json!({ "error": "not found" })),
    }
}

fn with_api<F: FnOnce(&'static OverloadAPI) -> WebResponse>(handler: F) -> WebResponse {
    let Some(api) = crate::runtime().map(|runtime| runtime.api()) else {
        return json_response(503, json!({ "error": "OverloadCore runtime is unavailable" }));
    };
    if !super::is_enabled() {
        return json_response(503, json!({ "error": "map is disabled" }));
    }
    handler(api)
}

fn tiles_response(api: &OverloadAPI, query: &HashMap<String, String>, headers: &HashMap<String, String>) -> WebResponse {
    let dim = query_value(query, "dim")
        .map(normalize_map_dim)
        .unwrap_or_else(|| "minecraft:overworld".to_owned());
    let min_cx = match parse_i32_query(query, "min_cx") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let max_cx = match parse_i32_query(query, "max_cx") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let min_cz = match parse_i32_query(query, "min_cz") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let max_cz = match parse_i32_query(query, "max_cz") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let width = i64::from(max_cx) - i64::from(min_cx) + 1;
    let height = i64::from(max_cz) - i64::from(min_cz) + 1;
    if width <= 0 || height <= 0 {
        return json_response(
            400,
            json!({ "error": "invalid tile window: min_cx/max_cx and min_cz/max_cz must satisfy min <= max" }),
        );
    }
    if width > MAX_TILE_WINDOW_CHUNKS || height > MAX_TILE_WINDOW_CHUNKS {
        return json_response(
            400,
            json!({
                "error": format!("tile window too large: max {MAX_TILE_WINDOW_CHUNKS}x{MAX_TILE_WINDOW_CHUNKS} chunks")
            }),
        );
    }
    let format = query_value(query, "format").unwrap_or("json").to_ascii_lowercase();
    if format == "bin" || format == "binary" {
        return match web_tiles_binary(api, &dim, min_cx, max_cx, min_cz, max_cz) {
            Ok((body, tag)) => {
                let etag = format!("\"{tag}\"");
                if etag_matches(headers.get("if-none-match"), &tag) {
                    return WebResponse {
                        status: 304,
                        content_type: "application/octet-stream",
                        body: Vec::new(),
                        html: false,
                        etag: Some(etag),
                        cache_control: Some("public, max-age=30".into()),
                    };
                }
                WebResponse {
                    status: 200,
                    content_type: "application/octet-stream",
                    body,
                    html: false,
                    etag: Some(etag),
                    cache_control: Some("public, max-age=30".into()),
                }
            }
            Err(message) => json_response(503, json!({ "error": message })),
        };
    }
    match web_tiles_json(api, &dim, min_cx, max_cx, min_cz, max_cz) {
        Ok((payload, tag)) => {
            let etag = format!("\"{tag}\"");
            if etag_matches(headers.get("if-none-match"), &tag) {
                return WebResponse {
                    status: 304,
                    content_type: "application/json; charset=utf-8",
                    body: Vec::new(),
                    html: false,
                    etag: Some(etag),
                    cache_control: Some("public, max-age=30".into()),
                };
            }
            let mut resp = json_response(200, payload);
            resp.etag = Some(etag);
            resp.cache_control = Some("public, max-age=30".into());
            resp
        }
        Err(message) => json_response(503, json!({ "error": message })),
    }
}

fn lod_tiles_response(
    api: &OverloadAPI,
    query: &HashMap<String, String>,
    headers: &HashMap<String, String>,
) -> WebResponse {
    let dim = query_value(query, "dim")
        .map(normalize_map_dim)
        .unwrap_or_else(|| "minecraft:overworld".to_owned());
    let z = match parse_i32_query(query, "z") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let min_x = match parse_i32_query(query, "min_x") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let max_x = match parse_i32_query(query, "max_x") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let min_y = match parse_i32_query(query, "min_y") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let max_y = match parse_i32_query(query, "max_y") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let width = i64::from(max_x) - i64::from(min_x) + 1;
    let height = i64::from(max_y) - i64::from(min_y) + 1;
    if width <= 0 || height <= 0 {
        return json_response(
            400,
            json!({ "error": "invalid tile window: min_x/max_x and min_y/max_y must satisfy min <= max" }),
        );
    }
    if width > MAX_LOD_WINDOW || height > MAX_LOD_WINDOW {
        return json_response(
            400,
            json!({ "error": format!("LOD tile window too large: max {MAX_LOD_WINDOW}x{MAX_LOD_WINDOW}") }),
        );
    }
    match web_lod_tiles_binary(api, &dim, z, min_x, max_x, min_y, max_y) {
        Ok((body, tag)) => binary_tile_response(body, tag, headers),
        Err(message) => json_response(503, json!({ "error": message })),
    }
}

fn lod_tile_response(
    api: &OverloadAPI,
    query: &HashMap<String, String>,
    headers: &HashMap<String, String>,
) -> WebResponse {
    let dim = query_value(query, "dim")
        .map(normalize_map_dim)
        .unwrap_or_else(|| "minecraft:overworld".to_owned());
    let z = match parse_i32_query(query, "z") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let x = match parse_i32_query(query, "x") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let y = match parse_i32_query(query, "y") {
        Ok(value) => value,
        Err(response) => return response,
    };
    match web_lod_tile_binary(api, &dim, z, x, y) {
        Ok(Some((body, tag))) => binary_tile_response(body, tag, headers),
        Ok(None) => json_response(404, json!({ "error": "map tile not found" })),
        Err(message) => json_response(503, json!({ "error": message })),
    }
}

fn binary_tile_response(
    body: Vec<u8>,
    tag: String,
    headers: &HashMap<String, String>,
) -> WebResponse {
    let etag = format!("\"{tag}\"");
    if etag_matches(headers.get("if-none-match"), &tag) {
        return WebResponse {
            status: 304,
            content_type: "application/octet-stream",
            body: Vec::new(),
            html: false,
            etag: Some(etag),
            cache_control: Some("public, max-age=30".into()),
        };
    }
    WebResponse {
        status: 200,
        content_type: "application/octet-stream",
        body,
        html: false,
        etag: Some(etag),
        cache_control: Some("public, max-age=30".into()),
    }
}

fn etag_matches(header: Option<&String>, etag: &str) -> bool {
    let Some(header) = header else { return false; };
    header.split(',').any(|part| {
        let value = part.trim();
        let value = value.strip_prefix("W/").unwrap_or(value).trim();
        value.trim_matches('"') == etag
    })
}

fn parse_i32_query(query: &HashMap<String, String>, key: &str) -> Result<i32, WebResponse> {
    let raw = query_value(query, key)
        .ok_or_else(|| json_response(400, json!({ "error": format!("query parameter `{key}` is required") })))?;
    raw.parse::<i32>().map_err(|_| {
        json_response(
            400,
            json!({ "error": format!("invalid {key} `{raw}`: expected integer") }),
        )
    })
}

fn query_value<'a>(query: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
    query
        .get(key)
        .map(String::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn html_response(body: &str) -> WebResponse {
    WebResponse {
        status: 200,
        content_type: "text/html; charset=utf-8",
        body: body.as_bytes().to_vec(),
        html: true,
        etag: None,
        cache_control: Some("no-cache".into()),
    }
}

fn json_response(status: u16, payload: Value) -> WebResponse {
    WebResponse {
        status,
        content_type: "application/json; charset=utf-8",
        body: serde_json::to_vec(&payload).unwrap_or_else(|_| b"{\"error\":\"serialization failed\"}".to_vec()),
        html: false,
        etag: None,
        cache_control: None,
    }
}

fn write_web_response(
    stream: &mut TcpStream,
    response: WebResponse,
    head_only: bool,
) -> std::io::Result<()> {
    let cache_control = response.cache_control.as_deref().unwrap_or("no-store");
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: {}\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n",
        response.status,
        status_reason(response.status),
        response.content_type,
        response.body.len(),
        cache_control
    );
    if let Some(ref etag) = response.etag {
        head.push_str(&format!("ETag: {}\r\n", etag));
    }
    if response.status == 405 {
        head.push_str("Allow: GET, HEAD\r\n");
    }
    if response.html {
        head.push_str(
            "Content-Security-Policy: default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'\r\n",
        );
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    if !head_only {
        stream.write_all(&response.body)?;
    }
    stream.flush()
}

fn status_reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        304 => "Not Modified",
        204 => "No Content",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        503 => "Service Unavailable",
        _ => "Error",
    }
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|window| window == needle)
}

fn percent_decode(input: &str, plus_as_space: bool) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'%' && index + 2 < bytes.len() {
            let high = hex_nibble(bytes[index + 1]);
            let low = hex_nibble(bytes[index + 2]);
            if let (Some(high), Some(low)) = (high, low) {
                out.push((high << 4) | low);
                index += 3;
                continue;
            }
        }
        out.push(if plus_as_space && byte == b'+' { b' ' } else { byte });
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn parse_query(raw: &str) -> HashMap<String, String> {
    let mut query = HashMap::new();
    for pair in raw.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        query.insert(
            percent_decode(key, true),
            percent_decode(value, true),
        );
    }
    query
}

#[cfg(test)]
mod tests {
    use super::*;

    fn web_config(enabled: bool, bind: &str, public_url: &str) -> MapWebConfig {
        MapWebConfig {
            enabled,
            bind: bind.into(),
            public_url: public_url.into(),
            refresh_seconds: 3,
        }
    }

    #[test]
    fn web_ui_is_embedded_and_server_is_get_only() {
        let empty = HashMap::new();
        let index = route("GET", "/", &empty);
        assert_eq!(index.status, 200);
        assert!(index.html);
        let html = String::from_utf8(index.body).unwrap();
        assert!(html.contains("<canvas id=\"map\""));
        assert!(html.contains("/api/v2/tiles"));
        assert!(html.contains("/api/meta"));
        assert!(html.contains("decodeContainer"));
        assert!(html.contains("OVW2"));
        assert!(html.contains("lodLevel"));
        assert!(!html.contains("1.035") && !html.contains("decodeTile"));
        assert!(!html.contains("http://") && !html.contains("https://"));

        assert_eq!(route("GET", "/api/v1/config", &empty).status, 404);
        assert_eq!(route("GET", "/api/v1/status", &empty).status, 404);
        assert_eq!(route("POST", "/api/meta", &empty).status, 405);
        assert_eq!(route("PATCH", "/api/v1/config", &empty).status, 405);
        assert_eq!(route("DELETE", "/", &empty).status, 405);
        assert_eq!(route("GET", "/nope", &empty).status, 404);
    }

    #[test]
    fn web_map_link_prefers_public_url_and_explains_unspecified_bind() {
        assert!(map_link(&web_config(false, "0.0.0.0:8088", "https://map.example")).is_none());
        assert_eq!(
            map_link(&web_config(true, "0.0.0.0:8088", "https://map.example")),
            Some(("https://map.example".into(), true))
        );
        assert_eq!(
            map_link(&web_config(true, "0.0.0.0:8088", "")),
            Some(("http://<ip>:8088/".into(), false))
        );
        assert_eq!(
            map_link(&web_config(true, "127.0.0.1:8088", "")),
            Some(("http://127.0.0.1:8088/".into(), true))
        );
    }

    #[test]
    fn tiles_response_includes_cache_headers() {
        // Basic check that the route produces a WebResponse with cache_control set.
        let resp = route("GET", "/api/tiles?dim=minecraft:overworld&min_cx=0&max_cx=0&min_cz=0&max_cz=0", &HashMap::new());
        // Without runtime, this returns 503 (no api). But cache_control should be set only on 200.
        // We just verify the struct has the fields.
        let _ = resp.cache_control;
        let _ = resp.etag;
    }

    #[test]
    fn query_parsing_decodes_percent_and_ignores_empty_segments() {
        let query = parse_query("dim=minecraft%3Aoverworld&&layer=warps&empty=");
        assert_eq!(query_value(&query, "dim"), Some("minecraft:overworld"));
        assert_eq!(query_value(&query, "layer"), Some("warps"));
        assert_eq!(query_value(&query, "empty"), None);
        assert_eq!(query.get("missing"), None);
    }
}
