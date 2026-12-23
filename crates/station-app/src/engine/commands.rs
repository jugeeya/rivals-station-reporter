//! The old Tauri command surface as plain functions. Same contracts, same
//! JSON shapes — the UI calls these (blocking ones from a background task
//! via `tokio::task::spawn_blocking`; see `ui`).

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{json, Value};
use station_core::hub::Hub;

use super::config::{self, Config};
use super::core::EngineInner;

pub fn get_state(engine: &Arc<EngineInner>) -> Value {
    engine.state()
}

pub fn save_config(engine: &Arc<EngineInner>, cfg: Config) -> Result<Value, String> {
    config::save(&engine.config_dir, &cfg)?;
    *engine.cfg.lock().unwrap() = cfg;
    engine.set_status("settings saved", false);
    engine.request_rebuild();
    Ok(engine.state())
}

/// Echo back what a pasted start.gg URL points at (event + entrant count),
/// so a wrong paste is caught at setup time instead of at the first set.
/// Blocking (network).
pub fn resolve_event(url: &str) -> Result<Value, String> {
    station_core::startgg_web::event_summary(url)
}

/// Auto-detected save/replays locations plus whether they exist — the
/// onboarding pre-fills from this.
pub fn default_paths() -> Value {
    let (save, replays) = config::default_save_paths();
    json!({
        "save": save.to_string_lossy(),
        "saveExists": save.is_file(),
        "replays": replays.to_string_lossy(),
        "replaysExists": replays.is_dir(),
    })
}

// ---- operator actions (all blocking) ---------------------------------------
// Everything but `list_available_sets` is an explicit operator click. The
// guards and the reasons behind them live on the `Hub` methods.

/// Run an operator action on the running hub, for the configured event.
fn on_hub(
    engine: &EngineInner,
    act: impl FnOnce(&Hub, &str) -> Result<Value, (Value, u16)>,
) -> Result<Value, String> {
    let hub = engine.hub().ok_or("operator mode is not running")?;
    let slug = engine.cfg.lock().unwrap().slug.clone();
    act(&hub, &slug).map_err(|(body, _)| body["error"].as_str().unwrap_or("hub error").to_string())
}

/// Finalize a station's set on start.gg — this advances the bracket.
pub fn report_winner(engine: &EngineInner, station: i64, set_id: &str, winner: &Value) -> Result<Value, String> {
    on_hub(engine, |hub, slug| hub.do_report(slug, station, &json!(set_id), winner))
}

/// Report a set from the Bracket screen, by its start.gg id. A station's
/// per-game data goes along when one tracked the set.
pub fn report_bracket_set(engine: &EngineInner, set_id: &str, winner: &Value) -> Result<Value, String> {
    on_hub(engine, |hub, slug| hub.do_report_set(slug, &json!(set_id), winner))
}

/// Replace a result the bracket already has, from the Bracket screen.
pub fn rereport_bracket_set(engine: &EngineInner, set_id: &str, winner: &Value) -> Result<Value, String> {
    on_hub(engine, |hub, slug| hub.do_rereport_set(slug, &json!(set_id), winner))
}

/// Replace a set's result with the operator's own — the console's result
/// editor. `games` is `[{winnerSlot, chars:[{slot, character}]}]`.
pub fn override_result(engine: &EngineInner, station: i64, set_id: &str, games: &Value) -> Result<Value, String> {
    on_hub(engine, |hub, slug| hub.do_override_result(slug, station, &json!(set_id), games))
}

/// Replace a station set's result that start.gg already has.
pub fn rereport_winner(engine: &EngineInner, station: i64, set_id: &str, winner: &Value) -> Result<Value, String> {
    on_hub(engine, |hub, slug| hub.do_rereport(slug, station, &json!(set_id), winner))
}

/// The station has the two players backwards: switch them, and remember it.
pub fn swap_players(engine: &EngineInner, station: i64, set_id: &str) -> Result<Value, String> {
    on_hub(engine, |hub, slug| hub.do_swap(slug, station, &json!(set_id)))
}

/// Remove a set from the console. start.gg is never touched.
pub fn delete_set(engine: &EngineInner, station: i64, set_id: &str) -> Result<Value, String> {
    on_hub(engine, |hub, slug| hub.do_delete(slug, station, &json!(set_id)))
}

/// Sets playing or ready to start, plus the event's stations and streams.
pub fn list_available_sets(engine: &EngineInner) -> Result<Value, String> {
    on_hub(engine, |hub, slug| hub.available_sets(slug))
}

/// Start a match on start.gg, assigning its station and/or stream first.
pub fn start_match(
    engine: &EngineInner,
    set_id: &str,
    station: Option<i64>,
    stream: Option<String>,
) -> Result<Value, String> {
    on_hub(engine, |hub, slug| hub.do_start_match(slug, &json!(set_id), station, stream))
}

/// Move a set to another station and/or stream without starting it.
pub fn reassign_destination(
    engine: &EngineInner,
    set_id: &str,
    station: Option<i64>,
    stream: Option<String>,
) -> Result<Value, String> {
    on_hub(engine, |hub, slug| hub.do_reassign_destination(slug, &json!(set_id), station, stream))
}

// ---- autostart ----------------------------------------------------------------
// auto-launch is the same crate tauri-plugin-autostart wraps, so behavior
// (launch agent on macOS, registry Run key on Windows, .desktop on Linux)
// matches what the Tauri build did.

fn launcher() -> Result<auto_launch::AutoLaunch, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    auto_launch::AutoLaunchBuilder::new()
        .set_app_name("Rivals Station Reporter")
        .set_app_path(&exe.to_string_lossy())
        .build()
        .map_err(|e| e.to_string())
}

pub fn set_autostart(enabled: bool) -> Result<(), String> {
    let l = launcher()?;
    if enabled { l.enable() } else { l.disable() }.map_err(|e| e.to_string())
}

pub fn get_autostart() -> Result<bool, String> {
    launcher()?.is_enabled().map_err(|e| e.to_string())
}

// ---- learned tags ---------------------------------------------------------------
// The hub's remembered tag -> entrant corrections (learned-tags.json, flat
// object; see hub.rs's learn_aliases). Exposed so a wrong correction can be
// forgotten from Settings instead of hand-editing JSON on the operator PC.

fn learned_file(engine: &EngineInner) -> (PathBuf, serde_json::Map<String, Value>) {
    let path = engine.config_dir.join("learned-tags.json");
    let map = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    (path, map)
}

pub fn learned_tags(engine: &EngineInner) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = learned_file(engine)
        .1
        .into_iter()
        .map(|(tag, v)| (tag, v.as_str().unwrap_or_default().to_string()))
        .collect();
    out.sort();
    out
}

pub fn forget_learned_tag(engine: &EngineInner, tag: &str) -> Result<(), String> {
    let (path, mut map) = learned_file(engine);
    map.remove(tag);
    let body = serde_json::to_string_pretty(&Value::Object(map)).map_err(|e| e.to_string())?;
    station_core::write_atomic(&path, &body).map_err(|e| e.to_string())?;
    // The running hub keeps its own in-memory copy; a rebuild (instant now)
    // reloads from disk so the forgotten pairing stops applying immediately.
    engine.request_rebuild();
    Ok(())
}
