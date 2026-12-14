//! Stream overlay output: `overlay.html` + `overlay-data.js` in the output
//! dir, for an OBS Browser source (local file). The page is static; only the
//! data file is rewritten, and only when its content changes, so the page can
//! poll it without flicker. A `<script src>` load (rather than fetch) is used
//! because it works from a `file://` page.

use std::collections::HashMap;
use std::path::Path;

use serde_json::{json, Value};
use station_core::live_reader::LiveStats;
use station_core::set_machine::Tally;

use crate::engine::config::Config;

/// What the overlay shows, from settings (`?hide=` / `?scale=` on the file
/// URL still override these in the page).
#[derive(Debug, Clone, PartialEq)]
pub struct Prefs {
    /// Whose record to show; None = guess.
    pub me: Option<String>,
    pub show_record: bool,
    pub show_set: bool,
    /// Switch to the current game's stats while a game is on (needs the
    /// live reader).
    pub show_stats: bool,
    pub scale: f64,
}

impl Default for Prefs {
    fn default() -> Self {
        Self { me: None, show_record: true, show_set: true, show_stats: true, scale: 1.0 }
    }
}

impl Prefs {
    pub fn from_config(cfg: &Config) -> Self {
        Self {
            me: Some(cfg.overlay_tag.trim().to_string()).filter(|t| !t.is_empty()),
            show_record: cfg.overlay_show_record,
            show_set: cfg.overlay_show_set,
            show_stats: cfg.overlay_show_stats,
            scale: if cfg.overlay_scale > 0.0 { cfg.overlay_scale } else { 1.0 },
        }
    }
}

/// The tag whose record the overlay shows: the chosen one, or else the tag
/// with the most games (the streamer is in every one; opponents rotate).
pub fn record_tag(tallies: &HashMap<String, Tally>, prefs: &Prefs) -> Option<String> {
    if let Some(me) = &prefs.me {
        return Some(me.clone());
    }
    tallies
        .iter()
        .filter(|(_, t)| t.games() > 0)
        .max_by(|(an, a), (bn, b)| a.games().cmp(&b.games()).then_with(|| bn.cmp(an)))
        .map(|(tag, _)| tag.clone())
}

const OVERLAY_HTML: &str = include_str!("../../assets/overlay.html");

/// The data file body: `window.RSR_OVERLAY = {...};`. `updatedAt` is left out
/// of `body` so the caller can compare content without it changing every tick.
///
/// `record` is the session's win/loss line for the streamer (see
/// [`record_tag`]); a chosen tag with no games yet shows 0-0.
pub fn data_body(
    session_games: u64,
    tallies: &HashMap<String, Tally>,
    snapshot: &Value,
    station: i64,
    prefs: &Prefs,
    stats: Option<&LiveStats>,
) -> Value {
    let record = record_tag(tallies, prefs).map(|tag| {
        let t = tallies.get(&tag).copied().unwrap_or_default();
        json!({
            "tag": tag,
            "gameWins": t.game_wins, "gameLosses": t.game_losses,
            "setWins": t.set_wins, "setLosses": t.set_losses,
        })
    });
    let live = snapshot.get("live").filter(|l| !l.is_null()).map(|l| {
        let players: Vec<Value> = l["players"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|p| json!({ "tag": p["tag"], "wins": p["wins"].as_i64().unwrap_or(0) }))
                    .collect()
            })
            .unwrap_or_default();
        json!({ "players": players, "games": l["games"] })
    });
    // the current game from the live reader, or the last one between games;
    // the streamer always first (they play everyone; opponents rotate)
    let me = record.as_ref().and_then(|r| r["tag"].as_str().map(str::to_string));
    let game = stats.filter(|g| g.players.len() == 2).map(|g| {
        let mut ps: Vec<&station_core::live_reader::LivePlayerStats> = g.players.iter().collect();
        if me.as_deref().is_some_and(|m| ps[1].tag == m && ps[0].tag != m) {
            ps.swap(0, 1);
        }
        let players: Vec<Value> = ps
            .iter()
            .map(|p| {
                json!({
                    "tag": p.tag, "character": p.character, "percent": p.percent, "stocks": p.stocks,
                    "openings": p.openings, "neutralWins": p.neutral_wins, "damageDealt": p.damage_dealt,
                    "damagePerOpening": (p.damage_per_opening * 10.0).round() / 10.0,
                    "openingsPerKill": p.openings_per_kill.map(|x| (x * 10.0).round() / 10.0),
                    "kills": p.kills,
                })
            })
            .collect();
        json!({ "inGame": g.in_game, "players": players })
    });
    json!({
        "sessionGames": session_games,
        "station": station,
        "record": record,
        "live": live,
        "game": game,
        "display": {
            "showRecord": prefs.show_record, "showSet": prefs.show_set, "showStats": prefs.show_stats,
            "scale": prefs.scale,
        },
    })
}

/// Make sure `overlay.html` is current and write the data file if `body`
/// differs from `last_written` (updated on a write). Also rewrites at least
/// every 10s so the page's staleness check can tell the app is still running.
pub fn write(
    out_dir: &Path,
    body: &Value,
    last_written: &mut Option<(String, i64)>,
) -> std::io::Result<()> {
    let now = station_core::now_sec();
    let body_str = body.to_string();
    if let Some((prev, at)) = last_written {
        if *prev == body_str && now - *at < 10 {
            return Ok(());
        }
    }
    std::fs::create_dir_all(out_dir)?;
    let html_path = out_dir.join("overlay.html");
    if std::fs::read_to_string(&html_path).ok().as_deref() != Some(OVERLAY_HTML) {
        std::fs::write(&html_path, OVERLAY_HTML)?;
    }
    let mut full = body.clone();
    full["updatedAt"] = json!(now);
    let js = format!("window.RSR_OVERLAY = {};\n", full);
    let data_path = out_dir.join("overlay-data.js");
    let tmp = out_dir.join("overlay-data.js.tmp");
    std::fs::write(&tmp, js)?;
    std::fs::rename(&tmp, &data_path)?;
    *last_written = Some((body_str, now));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_carries_count_and_live_score() {
        let snap = json!({
            "history": [],
            "live": {"games": 2, "players": [
                {"tag": "A", "char": "Fleet", "wins": 1, "slot": 0},
                {"tag": "B", "char": "Kragg", "wins": 1, "slot": 1},
            ]},
        });
        let b = data_body(7, &HashMap::new(), &snap, 3, &Prefs::default(), None);
        assert_eq!(b["sessionGames"], 7);
        assert_eq!(b["live"]["players"][1]["tag"], "B");
        assert_eq!(b["live"]["players"][0]["wins"], 1);
    }

    #[test]
    fn record_is_the_tag_with_most_games() {
        let mut t = HashMap::new();
        t.insert("ME".to_string(), Tally { game_wins: 3, game_losses: 1, set_wins: 1, set_losses: 0 });
        t.insert("A".to_string(), Tally { game_wins: 1, game_losses: 2, set_wins: 0, set_losses: 1 });
        t.insert("B".to_string(), Tally { game_wins: 0, game_losses: 1, set_wins: 0, set_losses: 0 });
        let b = data_body(4, &t, &json!({"live": null}), 1, &Prefs::default(), None);
        assert_eq!(b["record"]["tag"], "ME");
        assert_eq!(b["record"]["gameWins"], 3);
        assert_eq!(b["record"]["setWins"], 1);
        assert!(data_body(0, &HashMap::new(), &json!({}), 1, &Prefs::default(), None)["record"].is_null());
    }

    #[test]
    fn a_chosen_tag_is_the_record_even_with_fewer_games() {
        let mut t = HashMap::new();
        t.insert("OPP".to_string(), Tally { game_wins: 2, game_losses: 1, set_wins: 0, set_losses: 0 });
        t.insert("JUGZ!".to_string(), Tally { game_wins: 1, game_losses: 1, set_wins: 0, set_losses: 0 });
        let prefs = Prefs { me: Some("JUGZ!".into()), show_record: true, show_set: false, show_stats: true, scale: 1.5 };
        let b = data_body(3, &t, &json!({"live": null}), 1, &prefs, None);
        assert_eq!(b["record"]["tag"], "JUGZ!");
        assert_eq!(b["record"]["gameWins"], 1);
        assert_eq!(b["display"]["showSet"], false);
        assert_eq!(b["display"]["scale"], 1.5);
        // chosen but no games yet: 0-0, not someone else's record
        let b = data_body(0, &HashMap::new(), &json!({}), 1, &prefs, None);
        assert_eq!(b["record"]["tag"], "JUGZ!");
        assert_eq!(b["record"]["gameLosses"], 0);
    }

    #[test]
    fn a_game_in_progress_carries_its_stats() {
        use station_core::live_reader::LivePlayerStats;
        let p = |tag: &str, openings| LivePlayerStats {
            tag: tag.into(),
            openings,
            neutral_wins: 2,
            damage_per_opening: 13.333,
            ..Default::default()
        };
        let mut g = LiveStats { in_game: true, gameplay_frame: 900, players: vec![p("A", 3), p("B", 5)] };
        let b = data_body(1, &HashMap::new(), &json!({}), 1, &Prefs::default(), Some(&g));
        assert_eq!(b["game"]["players"][1]["openings"], 5);
        assert_eq!(b["game"]["players"][0]["damagePerOpening"], 13.3);
        assert_eq!(b["display"]["showStats"], true);
        // once the game ends it stays up as the last game
        g.in_game = false;
        let b = data_body(1, &HashMap::new(), &json!({}), 1, &Prefs::default(), Some(&g));
        assert_eq!(b["game"]["inGame"], false);
        // the streamer is always the first column
        let prefs = Prefs { me: Some("B".into()), ..Prefs::default() };
        let b = data_body(1, &HashMap::new(), &json!({}), 1, &prefs, Some(&g));
        assert_eq!(b["game"]["players"][0]["tag"], "B");
        assert_eq!(b["game"]["players"][0]["openings"], 5);
    }

    #[test]
    fn no_live_set_is_null() {
        let b = data_body(0, &HashMap::new(), &json!({"history": [], "live": null}), 1, &Prefs::default(), None);
        assert!(b["live"].is_null());
    }

    #[test]
    fn writes_html_and_data_once_until_content_changes() {
        let dir = std::env::temp_dir().join(format!("overlaytest_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut last = None;
        let b = data_body(1, &HashMap::new(), &json!({"live": null}), 1, &Prefs::default(), None);
        write(&dir, &b, &mut last).unwrap();
        assert!(dir.join("overlay.html").is_file());
        let js = std::fs::read_to_string(dir.join("overlay-data.js")).unwrap();
        assert!(js.starts_with("window.RSR_OVERLAY = {"));
        assert!(js.contains("\"sessionGames\":1"));
        let b2 = data_body(2, &HashMap::new(), &json!({"live": null}), 1, &Prefs::default(), None);
        write(&dir, &b2, &mut last).unwrap();
        let js2 = std::fs::read_to_string(dir.join("overlay-data.js")).unwrap();
        assert!(js2.contains("\"sessionGames\":2"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
