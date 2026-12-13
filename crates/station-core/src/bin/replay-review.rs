//! VOD-review report from Rivals 2 replays.
//!
//! ```text
//! cargo run --release -p station-core --bin replay-review -- \
//!     [--me TAG_OR_NAME] [--from 2026-12-12_17-27] [--to 2026-12-12_17-36] \
//!     [--calibrate DIR_OR_FILE]... [--out report.md] [--json data.json] \
//!     [--clips clips.json] DIR_OR_FILE...
//! ```
//!
//! Folders are scanned for `.rpl` files; `--from`/`--to` filter by the
//! timestamp the game puts at the start of replay file names. Games are
//! grouped into sets by opponent and the game's own set count. `--calibrate`
//! adds more replays (not reported on) to learn move reach from.
//! `--clips` writes every moment the report cites (file, frame, timestamps)
//! for `tools/clips/render-clips.mjs`, which renders them as GIFs.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use station_core::replay_decode::timeline::Timeline;
use station_core::replay_decode::{BuildStore, DecodedReplay};
use station_core::replay_review::{analyze, survival_di, DiVerdict, GameReview, Hit, Reach, TUMBLE_SPEED};

struct Game {
    path: PathBuf,
    name: String,
    result: DecodedReplay,
    timeline: Timeline,
}

fn collect(args: &[String], from: Option<&str>, to: Option<&str>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for a in args {
        let p = PathBuf::from(a);
        if p.is_dir() {
            for e in std::fs::read_dir(&p).into_iter().flatten().flatten() {
                out.push(e.path());
            }
        } else {
            out.push(p);
        }
    }
    out.retain(|p| {
        let n = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        p.extension().and_then(|x| x.to_str()) == Some("rpl")
            && from.is_none_or(|f| n >= f)
            && to.is_none_or(|t| n < t)
    });
    out.sort();
    out.dedup();
    out
}

fn load(store: &BuildStore, paths: &[PathBuf]) -> Vec<Game> {
    load_map(store, paths, Some)
}

/// Decode `paths` on a few threads, keeping only what `f` returns per game
/// (so calibration runs don't hold every timeline at once).
fn load_map<T: Send>(store: &BuildStore, paths: &[PathBuf], f: impl Fn(Game) -> Option<T> + Sync) -> Vec<T> {
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(8);
    let f = &f;
    let mut games: Vec<Option<T>> = (0..paths.len()).map(|_| None).collect();
    std::thread::scope(|sc| {
        for (k, chunk) in games.chunks_mut(paths.len().div_ceil(threads).max(1)).enumerate() {
            let base = k * paths.len().div_ceil(threads).max(1);
            sc.spawn(move || {
                for (j, slot) in chunk.iter_mut().enumerate() {
                    let path = &paths[base + j];
                    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
                    let r = store.decode_file(path).and_then(|result| {
                        store.timeline_file(path).map(|timeline| Game { path: path.clone(), name: name.clone(), result, timeline })
                    });
                    match r {
                        Ok(g) => *slot = f(g),
                        Err(e) => eprintln!("skip {name}: {e}"),
                    }
                }
            });
        }
    });
    games.into_iter().flatten().collect()
}

fn me_slot(g: &Game, me: &str) -> Option<usize> {
    let me = me.to_lowercase();
    g.result
        .players
        .iter()
        .find(|p| {
            p.tag.as_deref().map(str::to_lowercase).as_deref() == Some(&me)
                || p.online_name.as_deref().map(str::to_lowercase).as_deref() == Some(&me)
        })
        .map(|p| p.slot as usize)
}

fn mmss(ms: f64) -> String {
    let s = (ms / 1000.0).max(0.0) as i64;
    format!("{}:{:02}", s / 60, s % 60)
}

/// "replay 3:12 / game 2:44": the replay's own time, and the match clock
/// elapsed since GO.
/// "replay 3:12 (game 2:44)": the replay's own time, and the match clock's
/// elapsed time (it starts at gameplay frame 100, as Sandbert's Space).
fn when(r: &GameReview, frame: usize) -> String {
    let gf = r.gameplay_frames[frame];
    let game = (gf - station_core::replay_review::CLOCK_START_FRAME).max(0) as f64 * 1000.0 / 60.0;
    let (replay, game) = (mmss(r.frame_ms[frame]), mmss(game));
    CITED.with(|c| c.borrow_mut().push((r.frame_ms.as_ptr() as usize, frame, gf, replay.clone(), game.clone())));
    format!("replay {replay} (game {game})")
}

thread_local! {
    /// Every moment `when` rendered: (review id, frame, gameplay frame,
    /// replay time, game time), for `--clips`.
    static CITED: RefCell<Vec<(usize, usize, i64, String, String)>> = const { RefCell::new(Vec::new()) };
}

fn name_of(g: &Game, slot: usize) -> String {
    g.result
        .players
        .iter()
        .find(|p| p.slot as usize == slot)
        .and_then(|p| p.tag.clone().or(p.online_name.clone()))
        .unwrap_or_else(|| format!("P{}", slot + 1))
}

fn cap(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

fn count<'a>(it: impl Iterator<Item = &'a str>) -> Vec<(String, usize)> {
    let mut m: HashMap<String, usize> = HashMap::new();
    for x in it {
        *m.entry(x.to_string()).or_default() += 1;
    }
    let mut v: Vec<_> = m.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    v
}

fn list(v: &[(String, usize)], k: usize) -> String {
    v.iter().take(k).map(|(m, n)| format!("{m} ×{n}")).collect::<Vec<_>>().join(", ")
}

/// What the player was doing, bucketed for "how did I get opened".
fn bucket(anim: &str, state: i64) -> String {
    use station_core::replay_review::*;
    if let Some(m) = attack_name(anim) {
        return format!("attacking ({m})");
    }
    let a = short_anim(anim);
    match state {
        ST_LANDING_LAG => format!("landing lag ({})", a.trim_start_matches("Landing_Lag_")),
        ST_AIRDODGE => "airdodge".into(),
        ST_WAVELAND => "waveland".into(),
        _ if SHIELD_STATES.contains(&state) => "shield".into(),
        ST_PARRY => "parry (whiffed)".into(),
        ST_TUMBLE => "tumble".into(),
        ST_LEDGE_HANG | ST_LEDGE_GRAB | ST_LEDGE_JUMP | ST_LEDGE_JUMP_START | ST_LEDGE_ROLL | ST_LEDGE_STAND => "ledge".into(),
        _ if DODGE_STATES.contains(&state) => "roll / spot dodge".into(),
        _ if GETUP_STATES.contains(&state) || TECH_STATES.contains(&state) => "getup / tech".into(),
        _ if STUN_STATES.contains(&state) => format!("stunned ({})", state_name(state)),
        10 | 11 => "double jump".into(),
        18 | 19 | 46 | 75 | 76 => "jump / jumpsquat".into(),
        7 | 8 | 66 | 67 | 68 | 89 => "dash / run".into(),
        12 | 13 | 96 => "falling".into(),
        _ => a.to_string(),
    }
}

fn di_word(h: &Hit) -> String {
    if h.kill_fx.as_deref() == Some("critical") {
        return "critical hit: lethal launch, DI couldn't save it".into();
    }
    if h.landed {
        return "landed on the DI frame, DI not readable".into();
    }
    let (v, rot) = survival_di(h);
    let st = h
        .di_stick
        .map(|(x, y)| {
            if (x * x + y * y).sqrt() < 0.3 {
                "neutral".to_string()
            } else {
                // stick relative to the launch direction: in = back toward
                // where the hit came from
                let away = h.kb_angle.to_radians().cos().signum();
                let horiz = if x.abs() < 0.3 { "" } else if x.signum() == away { "away" } else { "in" };
                let vert = if y > 0.3 { "up" } else if y < -0.3 { "down" } else { "" };
                [vert, horiz].iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join("-")
            }
        })
        .unwrap_or_else(|| "?".into());
    let verdict = match v {
        DiVerdict::None => "no DI",
        DiVerdict::Good => "survival DI ✓",
        DiVerdict::Poor => "DI didn't help (wrong way or along the launch)",
        DiVerdict::NotApplicable => "n/a",
    };
    let used = if rot.abs() < 1.0 {
        String::new()
    } else if (rot.abs() - h.max_di).abs() < 1.0 {
        format!(" (full DI {rot:+.0}° of ±{:.0}°)", h.max_di)
    } else {
        format!(" (partial {rot:+.0}° of ±{:.0}°)", h.max_di)
    };
    let tags = [(h.crouch_cancel, ", crouch cancelled"), (h.sdi, ", SDI")]
        .iter()
        .filter(|(on, _)| *on)
        .map(|(_, t)| *t)
        .collect::<String>();
    format!("stick {st}, launch {:.0}°→{}, {verdict}", h.kb_angle, h.kb_angle_after.map(|a| format!("{a:.0}°")).unwrap_or("?".into()))
        + &used
        + &tags
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut opt = |flag: &str| -> Vec<String> {
        let mut out = Vec::new();
        while let Some(i) = args.iter().position(|a| a == flag) {
            args.remove(i);
            if i < args.len() {
                out.push(args.remove(i));
            }
        }
        out
    };
    let me = opt("--me").pop();
    let from = opt("--from").pop();
    let to = opt("--to").pop();
    let calib = opt("--calibrate");
    let out = opt("--out").pop();
    let json = opt("--json").pop();
    let clips = opt("--clips").pop();
    if args.is_empty() {
        eprintln!("usage: replay-review [--me NAME] [--from TS] [--to TS] [--calibrate PATH]... [--out FILE] [--json FILE] [--clips FILE] PATH...");
        std::process::exit(2);
    }
    let store = BuildStore::new(std::env::var_os("RIVALS_SCHEMA_CACHE").map(PathBuf::from), true);
    let paths = collect(&args, from.as_deref(), to.as_deref());
    eprintln!("decoding {} replays…", paths.len());
    let games = load(&store, &paths);
    if games.is_empty() {
        eprintln!("nothing decodable");
        std::process::exit(1);
    }
    let me = me.unwrap_or_else(|| {
        let names = count(games.iter().flat_map(|g| g.result.players.iter().filter_map(|p| p.online_name.as_deref())));
        names.first().map(|(n, _)| n.clone()).unwrap_or_default()
    });

    // reach: from the reviewed games plus calibration replays
    let mut reach = Reach::default();
    let cpaths: Vec<PathBuf> = collect(&calib, None, None).into_iter().filter(|p| !paths.contains(p)).collect();
    if !cpaths.is_empty() {
        eprintln!("calibrating reach on {} more replays…", cpaths.len());
    }
    let learned = load_map(&store, &cpaths, |g| {
        let mut r = Reach::default();
        r.learn(&g.timeline, &analyze(&g.timeline, None).hits);
        Some(r)
    });
    for g in &games {
        reach.learn(&g.timeline, &analyze(&g.timeline, None).hits);
    }
    for r in learned {
        for (k, v) in r.samples {
            reach.samples.entry(k).or_default().extend(v);
        }
    }
    let reviews: Vec<GameReview> = games.iter().map(|g| analyze(&g.timeline, Some(&reach))).collect();

    // sets: consecutive games vs the same opponent while the set count grows
    let mut sets: Vec<Vec<usize>> = Vec::new();
    let mut prev: Option<(String, usize)> = None;
    for (k, g) in games.iter().enumerate() {
        let Some(ms) = me_slot(g, &me) else { continue };
        let opp = g.result.players.iter().find(|p| p.slot as usize != ms).and_then(|p| p.online_name.clone()).unwrap_or_default();
        let hist = g.result.players.iter().find(|p| p.slot as usize == ms).map(|p| p.set_history.len()).unwrap_or(0);
        match &prev {
            Some((o, h)) if *o == opp && hist > *h => sets.last_mut().unwrap().push(k),
            _ => sets.push(vec![k]),
        }
        prev = Some((opp, hist));
    }

    let mut md = String::new();
    let _ = writeln!(md, "# Replay review for {me}\n");
    let _ = writeln!(
        md,
        "Generated by `replay-review` from {} replay(s). Times are given as **replay time** (the replay file's own clock, from when recording started) and **game time** (since GO). Reach for move suggestions was learned from {} hits across {} replays.\n",
        games.len(),
        reach.samples.values().map(Vec::len).sum::<usize>(),
        games.len() + cpaths.len()
    );
    for set in &sets {
        let g0 = &games[set[0]];
        let ms0 = me_slot(g0, &me).unwrap();
        let opp_slot = g0.result.players.iter().find(|p| p.slot as usize != ms0).map(|p| p.slot as usize).unwrap_or(0);
        let opp = name_of(g0, opp_slot);
        let opp_char = g0.result.players.iter().find(|p| p.slot as usize == opp_slot).and_then(|p| p.character.clone()).unwrap_or_default();
        let wins = set.iter().filter(|k| games[**k].result.winner().map(|w| w.slot as usize) == me_slot(&games[**k], &me)).count();
        let _ = writeln!(md, "## vs {opp} ({}) — {}-{} over {} game(s)\n", cap(&opp_char), wins, set.len() - wins, set.len());
        let _ = writeln!(md, "| Game | Stage | Result | Stocks left | Dmg dealt / taken | Openings (you / them) | Dmg per opening | Openings per kill |");
        let _ = writeln!(md, "|---|---|---|---|---|---|---|---|");
        for (gi, k) in set.iter().enumerate() {
            let (g, r) = (&games[*k], &reviews[*k]);
            let s = me_slot(g, &me).unwrap();
            let o = r.stats.keys().copied().find(|x| *x != s).unwrap_or(0);
            let won = g.result.winner().map(|w| w.slot as usize) == Some(s);
            let stocks = g.result.players.iter().find(|p| p.slot as usize == if won { s } else { o }).and_then(|p| p.stocks).unwrap_or(0);
            let (a, b) = (&r.stats[&s], &r.stats[&o]);
            let _ = writeln!(
                md,
                "| {} `{}` | {} | {} | {} | {} / {} | {} / {} | {:.0} / {:.0} | {} / {} |",
                gi + 1,
                g.name.get(11..19).unwrap_or(""),
                r.stage,
                if won { "**win**" } else { "loss" },
                stocks,
                a.damage_dealt,
                a.damage_taken,
                a.openings,
                b.openings,
                a.damage_per_opening,
                b.damage_per_opening,
                a.openings_per_kill.map(|x| format!("{x:.1}")).unwrap_or("–".into()),
                b.openings_per_kill.map(|x| format!("{x:.1}")).unwrap_or("–".into()),
            );
        }
        md.push('\n');

        // ---- per-set aggregates
        let mut my_kills = Vec::new();
        let mut my_deaths = Vec::new();
        let mut opened_by = Vec::new();
        let mut opened_while = Vec::new();
        let mut my_openers = Vec::new();
        let mut escapable = Vec::new();
        let mut di_rows = Vec::new();
        let mut combo_di = (0usize, 0usize);
        let mut ledge = Vec::new();
        let mut techs = (0, 0, 0);
        let mut missed_techs: Vec<String> = Vec::new();
        let mut missed = Vec::new();
        let mut better = Vec::new();
        let mut whiff_punished = Vec::new();
        let mut hit_recovering = Vec::new();
        for (gi, k) in set.iter().enumerate() {
            let (g, r) = (&games[*k], &reviews[*k]);
            let s = me_slot(g, &me).unwrap();
            let tag = format!("G{}", gi + 1);
            for d in &r.deaths {
                let kh = d.killing_hit.map(|h| &r.hits[h]);
                let line = (
                    tag.clone(),
                    when(r, d.frame),
                    d.percent,
                    kh.map(|h| h.mv.clone()).unwrap_or_else(|| "no hit (SD / recovery)".into()),
                    d.blastzone,
                    d.offstage_when_hit,
                    kh.cloned(),
                    d.opening.map(|o| r.openings[o].hits.len()).unwrap_or(0),
                );
                if d.slot == s {
                    my_deaths.push(line);
                } else {
                    my_kills.push(line);
                }
            }
            for o in &r.openings {
                let h0 = &r.hits[o.hits[0]];
                if o.defender == s {
                    opened_by.push(h0.mv.clone());
                    opened_while.push((bucket(&h0.defender_was, h0.defender_state), tag.clone(), when(r, h0.frame), o.damage, o.killed));
                    for &hi in &o.hits[1..] {
                        let h = &r.hits[hi];
                        combo_di.1 += 1;
                        if h.di_stick.is_some_and(|(x, y)| (x * x + y * y).sqrt() < 0.3) {
                            combo_di.0 += 1;
                        }
                        if h.defender_free_before >= 3 {
                            escapable.push((tag.clone(), when(r, h.frame), h.defender_free_before, h.defender_was.clone(), h.mv.clone(), h.percent_after));
                        }
                    }
                    let recovering = h0.defender_was.starts_with("USpecial") || h0.defender_was.starts_with("FSpecialAir");
                    if recovering {
                        hit_recovering.push((tag.clone(), when(r, h0.frame), h0.defender_was.clone(), h0.mv.clone(), o.damage, o.killed));
                    } else if h0.defender_state == station_core::replay_review::ST_LANDING_LAG
                        || station_core::replay_review::attack_name(&h0.defender_was).is_some()
                    {
                        whiff_punished.push((tag.clone(), when(r, h0.frame), h0.defender_was.clone(), h0.mv.clone(), o.damage, o.killed));
                    }
                } else {
                    my_openers.push(h0.mv.clone());
                }
            }
            for h in r.hits.iter().filter(|h| h.defender == s && h.kb_speed >= TUMBLE_SPEED && h.percent_after >= 70) {
                di_rows.push((tag.clone(), when(r, h.frame), h.clone(), r.deaths.iter().any(|d| d.slot == s && d.killing_hit.map(|k| r.hits[k].frame) == Some(h.frame))));
            }
            for l in r.ledge.iter().filter(|l| l.slot == s) {
                ledge.push((l.option.clone(), l.punished, tag.clone(), when(r, l.frame)));
            }
            for kd in r.knockdowns.iter().filter(|k| k.slot == s) {
                if kd.teched {
                    techs.0 += 1;
                } else {
                    techs.1 += 1;
                    if kd.followed_up {
                        techs.2 += 1;
                    }
                    missed_techs.push(format!("{tag} {}{}", when(r, kd.frame), if kd.followed_up { " (followed up)" } else { "" }));
                }
            }
            for m in r.missed_punishes.iter().filter(|m| m.slot == s) {
                missed.push((tag.clone(), when(r, m.frame), m.clone()));
            }
            for b in r.better_moves.iter().filter(|b| b.slot == s) {
                better.push((tag.clone(), when(r, b.frame), b.clone()));
            }
        }

        let _ = writeln!(md, "### Kills and deaths\n");
        let _ = writeln!(md, "**You took stocks with:**\n");
        for (t, w, p, mv, bz, off, _, nh) in &my_kills {
            let _ = writeln!(md, "- {t} {w}: **{mv}** at {p}% ({bz} blast zone{}{})", if *off { ", edgeguard" } else { "" }, if *nh > 1 { format!(", end of a {nh}-hit opening") } else { String::new() });
        }
        let _ = writeln!(md, "\n**You lost stocks to:**\n");
        for (t, w, p, mv, bz, off, kh, nh) in &my_deaths {
            let di = kh.as_ref().map(|h| format!("; {}", di_word(h))).unwrap_or_default();
            let _ = writeln!(md, "- {t} {w}: **{mv}** at {p}% ({bz} blast zone{}{}){di}", if *off { ", hit offstage" } else { "" }, if *nh > 1 { format!(", end of a {nh}-hit opening") } else { String::new() });
        }
        let kp: Vec<i64> = my_kills.iter().map(|k| k.2).collect();
        let dp: Vec<i64> = my_deaths.iter().map(|k| k.2).collect();
        let avg = |v: &[i64]| if v.is_empty() { "–".to_string() } else { format!("{:.0}%", v.iter().sum::<i64>() as f64 / v.len() as f64) };
        let _ = writeln!(md, "\nAverage percent: you killed at **{}**, you died at **{}**.\n", avg(&kp), avg(&dp));

        let _ = writeln!(md, "### Neutral: who opened whom\n");
        let _ = writeln!(md, "- Your openers: {}", list(&count(my_openers.iter().map(String::as_str)), 8));
        let _ = writeln!(md, "- {opp}'s openers on you: {}", list(&count(opened_by.iter().map(String::as_str)), 8));
        let ow = count(opened_while.iter().map(|o| o.0.as_str()));
        let _ = writeln!(md, "- What you were doing when {opp} opened you: {}\n", list(&ow, 8));
        if !whiff_punished.is_empty() {
            let _ = writeln!(md, "Openings {opp} got off your whiffs / landing lag ({}):\n", whiff_punished.len());
            for (t, w, was, mv, dmg, killed) in whiff_punished.iter().take(12) {
                let _ = writeln!(md, "- {t} {w}: you were in {was}, punished by {mv} for {dmg}%{}", if *killed { " (**killed**)" } else { "" });
            }
            md.push('\n');
        }
        if !hit_recovering.is_empty() {
            let _ = writeln!(md, "Openings {opp} got by hitting you out of a recovery special ({}):\n", hit_recovering.len());
            for (t, w, was, mv, dmg, killed) in hit_recovering.iter().take(12) {
                let _ = writeln!(md, "- {t} {w}: you were in {was}, hit by {mv} for {dmg}%{}", if *killed { " (**killed**)" } else { "" });
            }
            md.push('\n');
        }

        let _ = writeln!(md, "### Getting comboed: DI and escapes\n");
        let _ = writeln!(
            md,
            "- Stick in neutral at the end of hitpause on {} of {} follow-up hits you took inside {opp}'s strings (no DI at all).",
            combo_di.0, combo_di.1
        );
        let _ = writeln!(md, "- Hits you took after already being actionable for 3+ frames inside a string (you had a chance to act; *what* you did is the anim shown): {}\n", escapable.len());
        for (t, w, fr, was, mv, p) in escapable.iter().take(12) {
            let _ = writeln!(md, "  - {t} {w}: free for {fr}f, doing {was}, then hit by {mv} (→{p}%)");
        }
        if !di_rows.is_empty() {
            let _ = writeln!(md, "\nLaunching hits you took at 70%+ (survival-DI check; inferred from the knockback rotation the replay shows):\n");
            for (t, w, h, killed) in &di_rows {
                let _ = writeln!(md, "- {t} {w}: {} at {}% — {}{}", h.mv, h.percent_after, di_word(h), if *killed { " — **died**" } else { "" });
            }
            let judged: Vec<DiVerdict> = di_rows
                .iter()
                .filter(|r| r.2.kill_fx.as_deref() != Some("critical"))
                .map(|r| survival_di(&r.2).0)
                .filter(|v| *v != DiVerdict::NotApplicable)
                .collect();
            let n = |w: DiVerdict| judged.iter().filter(|v| **v == w).count();
            let crit = di_rows.iter().filter(|r| r.2.kill_fx.as_deref() == Some("critical")).count();
            let _ = writeln!(
                md,
                "\nSurvival DI on the {} that DI could affect: {} good, {} none, {} wrong way / not useful. ({crit} critical hits, which no DI survives, left out.)\n",
                judged.len(),
                n(DiVerdict::Good),
                n(DiVerdict::None),
                n(DiVerdict::Poor)
            );
        }
        let _ = writeln!(md, "### Fast falls, crouch cancels, SDI (from the game's own effects)\n");
        let _ = writeln!(md, "| Game | Fast falls (you / them) | Your aerial landings fast-fallen | Their aerial landings fast-fallen | Crouch cancels (you / them) | SDI (you / them) |");
        let _ = writeln!(md, "|---|---|---|---|---|---|");
        for (gi, k) in set.iter().enumerate() {
            let (g, r) = (&games[*k], &reviews[*k]);
            let s = me_slot(g, &me).unwrap();
            let o = r.stats.keys().copied().find(|x| *x != s).unwrap_or(0);
            let (a, b) = (&r.stats[&s], &r.stats[&o]);
            let frac = |x: &station_core::replay_review::PlayerStats| {
                format!("{}/{}", x.aerial_landings_fast_fallen, x.aerial_landings)
            };
            let _ = writeln!(
                md,
                "| {} | {} / {} | {} | {} | {} / {} | {} / {} |",
                gi + 1,
                a.fast_falls,
                b.fast_falls,
                frac(a),
                frac(b),
                a.crouch_cancels,
                b.crouch_cancels,
                a.sdis,
                b.sdis
            );
        }
        md.push('\n');
        let _ = writeln!(md, "### Techs and ledge\n");
        let _ = writeln!(md, "- Techs: {} teched, {} missed ({} of the missed techs got followed up within 1 s).", techs.0, techs.1, techs.2);
        for m in &missed_techs {
            let _ = writeln!(md, "  - missed tech {m}");
        }
        let lc = count(ledge.iter().map(|l| l.0.as_str()));
        let mut lp: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
        for l in &ledge {
            let e = lp.entry(l.0.as_str()).or_default();
            e.0 += 1;
            if l.1 {
                e.1 += 1;
            }
        }
        let _ = writeln!(
            md,
            "- Ledge options ({} total): {}\n",
            ledge.len(),
            lc.iter().map(|(o, n)| format!("{o} ×{n} (hit within 1.5 s: {})", lp[o.as_str()].1)).collect::<Vec<_>>().join(", ")
        );

        let _ = writeln!(md, "### Punishes left on the table (inference)\n");
        let _ = writeln!(md, "{opp} was stuck (landing lag / missed tech / parry stun) within the learned reach of a move of yours that comes out in time, you were free, and no hit followed: **{}** times.\n", missed.len());
        let by_kind = count(missed.iter().map(|m| m.2.opponent_was.as_str()));
        let _ = writeln!(md, "By what {opp} was doing: {}\n", list(&by_kind, 6));
        for (t, w, m) in missed.iter().take(15) {
            let _ = writeln!(md, "- {t} {w}: {} ({}f window, {:.0} ahead / {:.0} up) — {} would fit", m.opponent_was, m.window, m.rel.0, m.rel.1, m.options.join(" / "));
        }
        let _ = writeln!(md, "\n### Whiffs where another move covered the spot (inference)\n");
        let pairs = count(better.iter().map(|b| b.2.used.as_str()));
        let _ = writeln!(md, "{} whiffed moves had {opp} inside a different, no-slower move's learned reach. Most common whiffed move: {}.\n", better.len(), list(&pairs, 5));
        for (t, w, b) in better.iter().filter(|b| b.2.opponent_stuck).take(12) {
            let _ = writeln!(md, "- {t} {w}: whiffed {} with {opp} stuck at {:.0} ahead / {:.0} up — {} covered it", b.used, b.rel.0, b.rel.1, b.instead.join(" / "));
        }
        md.push('\n');
    }

    // reach table, so suggestions can be sanity-checked
    let _ = writeln!(md, "## Learned reach (where the opponent was when a move that hit was started)\n");
    let _ = writeln!(md, "| Character | Move | Samples | Ahead (cm) | Up (cm) |\n|---|---|---|---|---|");
    let mut keys: Vec<_> = reach.samples.keys().cloned().collect();
    keys.sort();
    for (c, m) in keys {
        if let Some(b) = reach.bx(&c, &m) {
            let _ = writeln!(md, "| {c} | {m} | {} | {:.0} … {:.0} | {:.0} … {:.0} |", b.n, b.x0, b.x1, b.y0, b.y1);
        }
    }
    let _ = writeln!(md, "\nFiles:\n");
    for g in &games {
        let _ = writeln!(md, "- `{}`", g.path.file_name().and_then(|n| n.to_str()).unwrap_or(""));
    }

    match out {
        Some(p) => {
            std::fs::write(&p, &md).expect("write report");
            eprintln!("wrote {p}");
        }
        None => print!("{md}"),
    }
    if let Some(p) = json {
        let v: Vec<_> = games.iter().zip(&reviews).map(|(g, r)| serde_json::json!({"file": g.name, "result": g.result, "review": r})).collect();
        std::fs::write(Path::new(&p), serde_json::to_string(&v).unwrap()).expect("write json");
    }
    if let Some(p) = clips {
        // which set and game number each review is, as the report names them
        let mut place: HashMap<usize, (usize, usize)> = HashMap::new();
        for (si, set) in sets.iter().enumerate() {
            for (gi, k) in set.iter().enumerate() {
                place.insert(*k, (si + 1, gi + 1));
            }
        }
        let id: HashMap<usize, usize> = reviews.iter().enumerate().map(|(k, r)| (r.frame_ms.as_ptr() as usize, k)).collect();
        let mut seen = std::collections::HashSet::new();
        let v: Vec<_> = CITED.with(|c| {
            c.borrow()
                .iter()
                .filter_map(|(rid, frame, gf, replay, game)| {
                    let k = *id.get(rid)?;
                    let (set, game_no) = *place.get(&k)?;
                    seen.insert((k, *frame)).then(|| {
                        serde_json::json!({
                            "set": set, "game": game_no, "file": games[k].name,
                            "path": games[k].path, "frame": frame, "gameplay_frame": gf,
                            "replay": replay, "game_time": game,
                        })
                    })
                })
                .collect()
        });
        std::fs::write(Path::new(&p), serde_json::to_string_pretty(&v).unwrap()).expect("write clips");
        eprintln!("wrote {} cited moments to {p}", v.len());
    }
}
