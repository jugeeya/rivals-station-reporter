//! Operator-mode wiring: builds the LAN hub + HTTP server from config and
//! exposes the pieces the engine loop needs.
//!
//! `players.json` (hand-written save-tag -> start.gg-tag
//! aliases) and `learned-tags.json` (corrections the operator made) live next
//! to the config; the hub merges learned over hand-written so a manual entry
//! can be corrected once. The engine's `TagDb` (`station_core::tagdb`) fills
//! in a third, lowest-precedence layer below both.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use serde_json::Value;
use station_core::hub::{AutoReport, Hub, HubServer};
use station_core::matching;

use crate::engine::config::Config;
use crate::engine::core::EngineInner;

/// How often the background sweep (`spawn_reported_elsewhere_sweep`) wakes up
/// to check for a set finalized directly on start.gg's own page. start.gg
/// allows ~80 requests/60s per token (see `startgg.rs`'s `MIN_INTERVAL_S`
/// comment), and the awaiting-report list is normally small (a handful of
/// sets at most), so one sweep costs at most a handful of `set_state` calls --
/// negligible against that budget even stacked on top of this hub's other
/// per-station traffic (live pushes, heartbeats). 90 seconds is picked as a
/// middle point in the 60-120s range: frequent enough that an operator does
/// not sit looking at a stale "awaiting report" row for long after a TO
/// finalizes it directly on start.gg, without adding meaningful load.
const SWEEP_INTERVAL_S: u64 = 90;

/// How often the auto-report sweep looks for a finished set to finalize.
/// Must divide `SWEEP_INTERVAL_S`, since both share one thread. Cheap when
/// there is nothing to do — a lock and a filter over the event's records —
/// so this is really "how soon after a set ends does the bracket move".
const AUTO_REPORT_TICK_S: u64 = 5;

pub struct HubPieces {
    pub url: String,
    pub port: u16,
    server: HubServer,
    sweep_stop: Arc<AtomicBool>,
}

impl HubPieces {
    pub fn stop(mut self) {
        // Every rebuild (any config save) spawns a fresh sweep thread; without
        // this signal the old one never learns it should exit and just keeps
        // ticking forever against an orphaned `Arc<Hub>` and a stale slug.
        self.sweep_stop.store(true, Ordering::SeqCst);
        self.server.stop();
    }
}

pub fn build_hub(inner: &Arc<EngineInner>, cfg: &Config) -> Result<HubPieces, String> {
    let here = &inner.config_dir;

    // Optional hand-written aliases, exactly like the Python widget.
    let aliases: Value = std::fs::read_to_string(here.join("players.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(Value::Null);
    let tag_map = matching::build_tag_map(if aliases.is_null() {
        None
    } else {
        Some(&aliases)
    });

    let log_inner = inner.clone();
    let snap_inner = inner.clone();
    let hub = Arc::new(Hub::new(
        (!cfg.startgg_token.is_empty()).then(|| cfg.startgg_token.clone()),
        Some(tag_map),
        // Lowest-precedence alias source — see `Hub::new`'s doc comment for
        // the full precedence order. The engine owns the one `TagDb` so a
        // pure `station` install (no hub at all) can use the same map for
        // the snapshot's `sgg` field — see `EngineInner::tagdb_map`.
        Some(inner.tagdb_map()),
        Some(here.join("hub-state.json").to_string_lossy().into_owned()),
        Some(Box::new(move |m| log_inner.log_line(m))),
        Some(Box::new(move |snap| {
            snap_inner.set_hub_snapshot(snap.clone());
            snap_inner.emit_state();
        })),
        Some(
            here.join("learned-tags.json")
                .to_string_lossy()
                .into_owned(),
        ),
    ));

    // So `/matchlogger/health` — and therefore a station's LAN discovery scan
    // — reports which event this hub is running, instead of a station
    // auto-connecting to an anonymous address.
    hub.set_event_slug(&cfg.slug);
    // A dry run must never advance a bracket on its own — that is the whole
    // point of the mode, and auto-report is the one path that would otherwise
    // write without anyone touching anything.
    hub.set_auto_report(AutoReport {
        enabled: cfg.auto_report && !cfg.dry_run,
    });

    let mut server = HubServer::new(hub.clone(), cfg.hub_port, "0.0.0.0");
    // Bind before spawning the sweep: if the port is taken, `?` returns here,
    // and a sweep spawned earlier would have no owner left to stop it — a
    // leaked thread polling start.gg every 90s against an orphaned hub, plus
    // one more per failed rebuild.
    let url = server.start()?;
    let sweep_stop = spawn_hub_sweeps(&hub);
    inner.set_hub_snapshot(hub.snapshot());
    inner.set_hub(Some(hub));
    Ok(HubPieces {
        url,
        port: cfg.hub_port,
        server,
        sweep_stop,
    })
}

/// The hub's two background sweeps, on one thread.
///
/// * **auto-report** (every [`AUTO_REPORT_TICK_S`]) finalizes finished sets.
///   It ticks far faster than the other sweep because it is what moves the
///   bracket: a 90-second poll would leave a station idle waiting for its
///   next set to be called.
/// * **reported-elsewhere** (every [`SWEEP_INTERVAL_S`]) is the safety net for
///   a set someone finalized directly on start.gg's own page. Without it a set
///   sits in "awaiting report" looking actionable forever, since `do_report`'s
///   own check only runs at the moment someone clicks Report.
///
/// Modeled on `station_core::tagdb::TagDb`'s `spawn_refresh` (`Arc<Self>`,
/// `thread::spawn` loop, `thread::sleep`): always spawns, but each tick only
/// does real work when there is something to do. `Hub` itself stays a plain
/// struct with callable sweep methods; this glue owns the thread's lifetime,
/// not `Hub::new` — the same split as `TagDb::load` (no thread) versus
/// `engine.rs` calling `spawn_refresh` separately.
fn spawn_hub_sweeps(hub: &Arc<Hub>) -> Arc<AtomicBool> {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_thread = stop.clone();
    let hub = hub.clone();
    thread::spawn(move || {
        let mut elapsed = 0u64;
        while !stop_thread.load(Ordering::SeqCst) {
            // Nothing to do without both a token (start.gg calls need one) and
            // a configured event slug (there's no bucket to sweep without one)
            // — mirrors TagDb's own "only do real work when due" gate.
            if hub.startgg.enabled() {
                if let Some(slug) = hub.event_slug() {
                    hub.sweep_auto_report(&slug);
                    if elapsed % SWEEP_INTERVAL_S == 0 {
                        hub.sweep_reported_elsewhere(&slug);
                    }
                }
            }
            // Sleep in 1s increments rather than one long sleep so a rebuild
            // stops this thread promptly instead of leaving it (and the
            // `Arc<Hub>` it holds) alive for the rest of a tick.
            for _ in 0..AUTO_REPORT_TICK_S {
                if stop_thread.load(Ordering::SeqCst) {
                    break;
                }
                thread::sleep(Duration::from_secs(1));
            }
            elapsed += AUTO_REPORT_TICK_S;
        }
    });
    stop
}
