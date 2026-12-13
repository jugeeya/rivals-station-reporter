//! VOD-review analysis over whole-game replay timelines
//! ([`crate::replay_decode::timeline`]): hits, openings (punishes), deaths,
//! DI, techs, ledge options, what got you opened, and missed punishes.
//!
//! Everything here is derived from what the replay records; see
//! `docs/review-knowledge.md` for the game knowledge the rules lean on and
//! for what is inference rather than measurement. Engine state numbers below
//! were mapped by watching which animations play in each state.

use std::collections::{BTreeMap, HashMap};

use serde::Serialize;

use crate::replay_decode::timeline::{CharFrame, Timeline};

// ------------------------------------------------------------------ states

/// Dead / waiting to respawn.
pub const ST_DEAD: i64 = 9;
pub const ST_ATTACK: i64 = 2;
pub const ST_AIRDODGE: i64 = 1;
pub const ST_LANDING_LAG: i64 = 51;
pub const ST_KNOCKDOWN: i64 = 47;
pub const ST_TUMBLE: i64 = 86;
pub const ST_PARRY: i64 = 59;
pub const ST_PARRY_STUN: i64 = 61;
pub const ST_LEDGE_GRAB: i64 = 53;
pub const ST_LEDGE_HANG: i64 = 54;
/// Can't act: hitstun (28-34, ends at `HitstunDuration`), flinch, grabbed,
/// knockdown, parry stun, special stun (85), wall bounce.
pub const STUN_STATES: &[i64] = &[17, 23, 28, 29, 30, 31, 32, 33, 34, ST_KNOCKDOWN, ST_PARRY_STUN, 85, 90];
/// Still "being punished": stun plus tumble, getups and techs.
pub const PUNISHED_STATES: &[i64] = &[17, 23, 28, 29, 30, 31, 32, 33, 34, ST_KNOCKDOWN, ST_PARRY_STUN, 85, 90, ST_TUMBLE, 20, 22, 64, 79];
pub const SHIELD_STATES: &[i64] = &[69, 72, 73, 74];

/// An opening ends once the defender has been free this long (as Slippi's
/// punish definition).
pub const OPENING_RESET_FRAMES: usize = 45;
/// Tumble threshold (cm/frame), dragdown "Hitting the Opponent".
pub const TUMBLE_SPEED: f64 = 26.0;

pub fn short_anim(anim: &str) -> &str {
    let last = anim.rsplit('.').next().unwrap_or(anim);
    // AN_Fle_FAir -> FAir
    let mut parts = last.splitn(3, '_');
    match (parts.next(), parts.next(), parts.next()) {
        (Some("AN"), Some(_), Some(rest)) => rest,
        _ => last,
    }
}

const ATTACKS: &[&str] = &[
    "Jab", "FTilt", "UTilt", "DTilt", "Dash_Attack", "DashAttack", "FStrong", "UStrong", "DStrong", "NAir", "FAir", "BAir",
    "UAir", "DAir", "NSpecial", "FSpecial", "USpecial", "DSpecial", "Grab", "Dash_Grab", "Pivot_Grab", "FThrow", "BThrow",
    "UThrow", "DThrow", "Pummel", "LedgeAttack", "LedgeSpecial", "Getup_Attack", "GetupAttack", "GetupSpecial",
    "Getup_Special",
];

/// The move an animation plays, if it is an attack (`"FAir"`, `"DSpecial"`).
pub fn attack_name(anim: &str) -> Option<&str> {
    let a = short_anim(anim);
    if a.starts_with("Landing_Lag") || a.starts_with("Grabbed") {
        return None;
    }
    ATTACKS
        .iter()
        .any(|p| a == *p || (a.starts_with(p) && !a[p.len()..].starts_with('_')) || a.starts_with(&format!("{p}_")))
        .then_some(a)
}

pub fn is_grab(mv: &str) -> bool {
    matches!(mv, "Grab" | "Dash_Grab" | "Pivot_Grab")
}

fn stunned(c: &CharFrame) -> bool {
    c.hitpause > 0 || STUN_STATES.contains(&c.state)
}
fn punished(c: &CharFrame) -> bool {
    c.hitpause > 0 || PUNISHED_STATES.contains(&c.state) || c.state == ST_DEAD
}

/// Startup (first active frame) of a character's moves, from dragdown.wiki
/// frame data. Used to judge whether a move fits in a punish window.
pub fn startup(character: &str, mv: &str) -> Option<i64> {
    let t: &[(&str, i64)] = match character {
        "fleet" => &[
            ("Jab", 6), ("FTilt", 11), ("UTilt", 11), ("DTilt", 10), ("Dash_Attack", 9), ("FStrong", 22), ("UStrong", 20),
            ("DStrong", 16), ("NAir", 4), ("FAir", 8), ("BAir", 9), ("UAir", 12), ("DAir", 18), ("Grab", 7), ("Dash_Grab", 10),
            ("Pivot_Grab", 10), ("DSpecial", 30), ("FSpecial", 28), ("USpecial", 11),
        ],
        "burnette" => &[
            ("Jab", 5), ("FTilt", 10), ("UTilt", 7), ("DTilt", 4), ("Dash_Attack", 16), ("FStrong", 15), ("UStrong", 8),
            ("DStrong", 8), ("NAir", 6), ("FAir", 5), ("BAir", 10), ("UAir", 5), ("DAir", 9), ("Grab", 7), ("Dash_Grab", 10),
            ("DSpecial", 5), ("FSpecial", 18), ("USpecial", 25),
        ],
        _ => &[],
    };
    let base = mv.trim_end_matches("Air").trim_end_matches('_');
    t.iter()
        .find(|(m, _)| *m == mv || (mv.ends_with("SpecialAir") && *m == base))
        .map(|(_, s)| *s)
}

fn is_aerial(mv: &str) -> bool {
    matches!(mv, "NAir" | "FAir" | "BAir" | "UAir" | "DAir")
}

// ------------------------------------------------------------------ events

#[derive(Debug, Clone, Serialize)]
pub struct Hit {
    /// Frame index into the timeline where the (first) damage landed.
    pub frame: usize,
    pub attacker: usize,
    pub defender: usize,
    /// Attack animation name (`"FAir"`), `"projectile"`-suffixed when an
    /// article did the hitting.
    pub mv: String,
    pub projectile: bool,
    pub damage: i64,
    pub percent_after: i64,
    /// Knockback speed (cm/frame) and angle (degrees, 0 = +x, 90 = up) as
    /// set by the hit, before DI.
    pub kb_speed: f64,
    pub kb_angle: f64,
    /// Knockback angle right after hitpause, i.e. after DI was applied.
    pub kb_angle_after: Option<f64>,
    /// Left stick held on the last frame of hitpause (DI input).
    pub di_stick: Option<(f64, f64)>,
    /// Frames the defender could act right before this hit (0 = true combo
    /// or first hit of an opening is not counted).
    pub defender_free_before: usize,
    /// What the defender was doing just before the hit.
    pub defender_was: String,
    pub defender_state: i64,
    pub defender_xy: (f64, f64),
    pub attacker_xy: (f64, f64),
}

#[derive(Debug, Clone, Serialize)]
pub struct Opening {
    pub attacker: usize,
    pub defender: usize,
    pub start: usize,
    pub end: usize,
    /// Indices into `GameReview::hits`.
    pub hits: Vec<usize>,
    pub damage: i64,
    pub killed: bool,
    pub start_percent: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Death {
    pub slot: usize,
    pub frame: usize,
    pub percent: i64,
    pub xy: (f64, f64),
    pub blastzone: &'static str,
    /// The last hit before the death, if within 5 s.
    pub killing_hit: Option<usize>,
    pub opening: Option<usize>,
    /// The killing hit landed while the victim was off the stage.
    pub offstage_when_hit: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct LedgeAction {
    pub slot: usize,
    pub frame: usize,
    pub option: String,
    /// Got hit within 90 frames of leaving the ledge.
    pub punished: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Knockdown {
    pub slot: usize,
    pub frame: usize,
    /// Teched (ground tech / tech roll) rather than missed.
    pub teched: bool,
    /// Got hit again within 60 frames.
    pub followed_up: bool,
}

/// A window where the opponent was stuck (landing lag, parry stun, missed
/// tech) near the player, who was free and didn't hit them.
#[derive(Debug, Clone, Serialize)]
pub struct MissedPunish {
    pub slot: usize,
    pub frame: usize,
    pub window: i64,
    pub opponent_was: String,
    pub rel: (f64, f64),
    /// Moves whose observed reach covers the opponent's position and whose
    /// startup fits the window, fastest first.
    pub options: Vec<String>,
}

/// A move that whiffed while another move's observed reach covered the
/// opponent.
#[derive(Debug, Clone, Serialize)]
pub struct BetterMove {
    pub slot: usize,
    pub frame: usize,
    pub used: String,
    pub instead: Vec<String>,
    /// The opponent was stuck (lag / stun), so their position was known.
    pub opponent_stuck: bool,
    pub rel: (f64, f64),
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct PlayerStats {
    pub damage_dealt: i64,
    pub damage_taken: i64,
    pub openings: usize,
    pub kills: usize,
    pub deaths: usize,
    pub hits: usize,
    pub damage_per_opening: f64,
    pub openings_per_kill: Option<f64>,
    pub kill_percents: Vec<i64>,
    pub death_percents: Vec<i64>,
    pub techs: usize,
    pub missed_techs: usize,
    pub parries: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct GameReview {
    pub stage: String,
    pub fighters: Vec<(usize, String, Option<String>)>,
    pub stage_edge: f64,
    pub hits: Vec<Hit>,
    pub openings: Vec<Opening>,
    pub deaths: Vec<Death>,
    pub ledge: Vec<LedgeAction>,
    pub knockdowns: Vec<Knockdown>,
    pub missed_punishes: Vec<MissedPunish>,
    pub better_moves: Vec<BetterMove>,
    pub stats: BTreeMap<usize, PlayerStats>,
    /// Frame index of the first gameplay frame, and the ms -> timestamp
    /// mapping is `frames[i].ms`.
    pub go_frame: usize,
    pub frame_ms: Vec<f64>,
}

// ------------------------------------------------------------------ reach

/// Where the opponent was (relative to the attacker, x toward the way the
/// attacker faced) when a move that hit was started, across many games:
/// a data-driven stand-in for hitbox reach.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Reach {
    /// (character, move) -> samples of (dx, dy).
    pub samples: HashMap<(String, String), Vec<(f64, f64)>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct ReachBox {
    pub x0: f64,
    pub x1: f64,
    pub y0: f64,
    pub y1: f64,
    pub n: usize,
}

fn pct(v: &mut [f64], p: f64) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let i = ((v.len() - 1) as f64 * p).round() as usize;
    v[i]
}

impl Reach {
    pub const MIN_SAMPLES: usize = 8;

    /// Learn from every direct (non-projectile) hit in `t`.
    pub fn learn(&mut self, t: &Timeline, hits: &[Hit]) {
        for h in hits.iter().filter(|h| !h.projectile) {
            let Some(start) = move_start(t, h.attacker, h.frame) else { continue };
            let (Some(a), Some(d)) = (&t.frames[start].chars[h.attacker], &t.frames[start].chars[h.defender]) else {
                continue;
            };
            let face = if a.facing < 0 { -1.0 } else { 1.0 };
            let ch = fighter_char(t, h.attacker);
            self.samples
                .entry((ch, h.mv.clone()))
                .or_default()
                .push(((d.x - a.x) * face, d.y - a.y));
        }
    }

    /// The 15th-85th percentile box of where hits from `mv` started.
    pub fn bx(&self, character: &str, mv: &str) -> Option<ReachBox> {
        let s = self.samples.get(&(character.to_string(), mv.to_string()))?;
        if s.len() < Self::MIN_SAMPLES {
            return None;
        }
        let mut xs: Vec<f64> = s.iter().map(|p| p.0).collect();
        let mut ys: Vec<f64> = s.iter().map(|p| p.1).collect();
        Some(ReachBox {
            x0: pct(&mut xs, 0.15),
            x1: pct(&mut xs, 0.85),
            y0: pct(&mut ys, 0.15),
            y1: pct(&mut ys, 0.85),
            n: s.len(),
        })
    }

    pub fn covers(&self, character: &str, mv: &str, rel: (f64, f64)) -> bool {
        self.bx(character, mv)
            .is_some_and(|b| rel.0 >= b.x0 && rel.0 <= b.x1 && rel.1 >= b.y0 && rel.1 <= b.y1)
    }

    pub fn moves(&self, character: &str) -> Vec<String> {
        let mut v: Vec<String> = self
            .samples
            .keys()
            .filter(|(c, m)| c == character && self.bx(c, m).is_some())
            .map(|(_, m)| m.clone())
            .collect();
        v.sort();
        v
    }
}

fn fighter_char(t: &Timeline, slot: usize) -> String {
    t.fighters
        .iter()
        .find(|f| f.slot as usize == slot)
        .map(|f| f.character.clone())
        .unwrap_or_default()
}

/// First frame of the attack animation `slot` is in at `frame`.
fn move_start(t: &Timeline, slot: usize, frame: usize) -> Option<usize> {
    let cur = t.frames[frame].chars[slot].as_ref()?;
    let mv = attack_name(&cur.anim)?;
    let mut i = frame;
    while i > 0 {
        let p = t.frames[i - 1].chars[slot].as_ref()?;
        if attack_name(&p.anim) != Some(mv) || p.state_timer > t.frames[i].chars[slot].as_ref()?.state_timer {
            break;
        }
        i -= 1;
    }
    Some(i)
}

// ------------------------------------------------------------------ analysis

fn angle(v: (f64, f64)) -> f64 {
    v.1.atan2(v.0).to_degrees()
}
fn speed(v: (f64, f64)) -> f64 {
    (v.0 * v.0 + v.1 * v.1).sqrt()
}

/// Half-width of the main stage: where fighters hang on the ledge, else the
/// furthest anyone stood.
fn stage_edge(t: &Timeline) -> f64 {
    let mut ledge: Vec<f64> = Vec::new();
    let mut ground = 0f64;
    for f in &t.frames {
        for c in f.chars.iter().flatten() {
            if c.state == ST_LEDGE_HANG {
                ledge.push(c.x.abs());
            }
            if c.grounded && c.y.abs() < 5.0 {
                ground = ground.max(c.x.abs());
            }
        }
    }
    if ledge.len() >= 5 {
        pct(&mut ledge, 0.5)
    } else {
        ground
    }
}

pub fn analyze(t: &Timeline, reach: Option<&Reach>) -> GameReview {
    let n = t.frames.len();
    let slots: Vec<usize> = t.fighters.iter().map(|f| f.slot as usize).collect();
    let edge = stage_edge(t);
    let go_frame = t.frames.iter().position(|f| f.gameplay_frame >= 0).unwrap_or(0);
    let ch = |i: usize, s: usize| t.frames[i].chars.get(s).and_then(|c| c.as_ref());

    // free-frame counters (how long each fighter has been able to act)
    let mut free_run: Vec<Vec<usize>> = vec![vec![0; n]; t.frames.first().map(|f| f.chars.len()).unwrap_or(0)];
    let mut unpunished_run = free_run.clone();
    for &s in &slots {
        for i in 0..n {
            let (fr, ur) = match ch(i, s) {
                Some(c) => (
                    if stunned(c) { 0 } else { 1 + if i > 0 { free_run[s][i - 1] } else { 0 } },
                    if punished(c) { 0 } else { 1 + if i > 0 { unpunished_run[s][i - 1] } else { 0 } },
                ),
                None => (0, 0),
            };
            free_run[s][i] = fr;
            unpunished_run[s][i] = ur;
        }
    }

    // ---- hits
    let mut atk_names: HashMap<(usize, i64), HashMap<String, usize>> = HashMap::new();
    let mut hits: Vec<Hit> = Vec::new();
    let mut raw: Vec<(usize, usize, usize, bool)> = Vec::new(); // frame, att, def, projectile
    for &d in &slots {
        for i in go_frame.max(1)..n {
            let (Some(p), Some(c)) = (ch(i - 1, d), ch(i, d)) else { continue };
            if c.damage <= p.damage || c.state == ST_DEAD || c.last_hit_by < 0 {
                continue;
            }
            let a = c.last_hit_by as usize;
            if a == d || !slots.contains(&a) {
                continue;
            }
            let att = ch(i, a);
            let projectile = att.is_some_and(|x| c.last_hit_host >= 0 && c.last_hit_host != x.entity);
            if let Some(x) = att {
                if !projectile {
                    if let Some(mv) = attack_name(&x.anim).or_else(|| ch(i - 1, a).and_then(|y| attack_name(&y.anim))) {
                        *atk_names.entry((a, c.last_hit_attack)).or_default().entry(mv.to_string()).or_default() += 1;
                    }
                }
            }
            raw.push((i, a, d, projectile));
        }
    }
    raw.sort();
    for (i, a, d, projectile) in raw {
        let c = ch(i, d).unwrap();
        let p = ch(i - 1, d).unwrap();
        let x = ch(i, a);
        let mv = if projectile {
            let by_id = atk_names
                .get(&(a, c.last_hit_attack))
                .and_then(|m| m.iter().max_by_key(|(_, n)| **n))
                .map(|(m, _)| m.clone());
            // else: the attacker's most recent attack within 4 s
            let recent = || {
                (0..240)
                    .filter_map(|k| i.checked_sub(k).and_then(|j| ch(j, a)).and_then(|y| attack_name(&y.anim)))
                    .next()
                    .map(str::to_string)
            };
            format!("{} (projectile)", by_id.or_else(recent).unwrap_or_else(|| "?".into()))
        } else {
            // the attacker's animation can already have moved on (or still
            // be starting) on the frame the damage shows: look a few back
            (0..=8)
                .filter_map(|k| i.checked_sub(k).and_then(|j| ch(j, a)).and_then(|y| attack_name(&y.anim)))
                .next()
                .unwrap_or("?")
                .to_string()
        };
        // merge multi-hits of the same move instance
        if let Some(last) = hits.last_mut() {
            if last.attacker == a && last.defender == d && last.mv == mv && i - last.frame <= 40 {
                let same_instance = (last.frame..=i).all(|j| {
                    ch(j, a).map(|x| attack_name(&x.anim) == Some(mv.as_str()) || projectile).unwrap_or(false)
                });
                if same_instance {
                    last.damage += c.damage - p.damage;
                    last.percent_after = c.damage;
                    let (sp, an, aa, di) = kb_info(t, d, i);
                    last.kb_speed = sp;
                    last.kb_angle = an;
                    last.kb_angle_after = aa;
                    last.di_stick = di;
                    continue;
                }
            }
        }
        let (sp, an, aa, di) = kb_info(t, d, i);
        hits.push(Hit {
            frame: i,
            attacker: a,
            defender: d,
            mv,
            projectile,
            damage: c.damage - p.damage,
            percent_after: c.damage,
            kb_speed: sp,
            kb_angle: an,
            kb_angle_after: aa,
            di_stick: di,
            defender_free_before: free_run[d][i - 1],
            defender_was: short_anim(&p.anim).to_string(),
            defender_state: p.state,
            defender_xy: (p.x, p.y),
            attacker_xy: x.map(|x| (x.x, x.y)).unwrap_or_default(),
        });
    }

    // ---- openings and deaths
    let mut openings: Vec<Opening> = Vec::new();
    let mut open: HashMap<(usize, usize), usize> = HashMap::new();
    let mut deaths: Vec<Death> = Vec::new();
    let mut hi = 0;
    for i in go_frame.max(1)..n {
        // close openings whose defender got free
        open.retain(|(_, d), oi| {
            if unpunished_run[*d][i] >= OPENING_RESET_FRAMES {
                openings[*oi].end = i;
                false
            } else {
                true
            }
        });
        while hi < hits.len() && hits[hi].frame == i {
            let h = &hits[hi];
            if let Some(oi) = open.remove(&(h.defender, h.attacker)) {
                openings[oi].end = i;
            }
            match open.get(&(h.attacker, h.defender)) {
                Some(&oi) => {
                    openings[oi].hits.push(hi);
                    openings[oi].damage += h.damage;
                }
                None => {
                    open.insert((h.attacker, h.defender), openings.len());
                    openings.push(Opening {
                        attacker: h.attacker,
                        defender: h.defender,
                        start: i,
                        end: i,
                        hits: vec![hi],
                        damage: h.damage,
                        killed: false,
                        start_percent: h.percent_after - h.damage,
                    });
                }
            }
            hi += 1;
        }
        for &s in &slots {
            let (Some(p), Some(c)) = (ch(i - 1, s), ch(i, s)) else { continue };
            if c.state == ST_DEAD && p.state != ST_DEAD {
                let killing_hit = hits
                    .iter()
                    .rposition(|h| h.defender == s && h.frame <= i && i - h.frame <= 300);
                let opening = open
                    .iter()
                    .find(|((_, d), _)| *d == s)
                    .map(|(_, oi)| *oi)
                    .filter(|_| killing_hit.is_some());
                if let Some(oi) = opening {
                    openings[oi].killed = true;
                    openings[oi].end = i;
                }
                open.retain(|(a, d), _| *d != s && *a != s);
                let blastzone = if p.y < -600.0 {
                    "bottom"
                } else if p.x.abs() > edge + 900.0 {
                    "side"
                } else if p.y > 1200.0 {
                    "top"
                } else {
                    "?"
                };
                let offstage_when_hit = killing_hit.is_some_and(|k| {
                    let (x, y) = hits[k].defender_xy;
                    x.abs() > edge || y < -60.0
                });
                deaths.push(Death {
                    slot: s,
                    frame: i,
                    percent: p.damage,
                    xy: (p.x, p.y),
                    blastzone,
                    killing_hit,
                    opening,
                    offstage_when_hit,
                });
            }
        }
    }
    for (_, oi) in open {
        openings[oi].end = n - 1;
    }

    // ---- knockdowns / techs, ledge options
    let mut knockdowns = Vec::new();
    let mut ledge = Vec::new();
    for &s in &slots {
        for i in go_frame.max(1)..n {
            let (Some(p), Some(c)) = (ch(i - 1, s), ch(i, s)) else { continue };
            let got_hit_within = |w: usize| hits.iter().any(|h| h.defender == s && h.frame > i && h.frame <= i + w);
            let tech = matches!(c.state, 79 | 64);
            if (c.state == ST_KNOCKDOWN || tech) && p.state != c.state && !matches!(p.state, 47 | 79 | 64) {
                knockdowns.push(Knockdown { slot: s, frame: i, teched: tech, followed_up: got_hit_within(60) });
            }
            if matches!(p.state, ST_LEDGE_HANG | ST_LEDGE_GRAB) && !matches!(c.state, ST_LEDGE_HANG | ST_LEDGE_GRAB) {
                let option = match c.state {
                    55 | 56 => "jump".to_string(),
                    57 => "roll".to_string(),
                    58 => "getup".to_string(),
                    ST_ATTACK => attack_name(&c.anim)
                        .or_else(|| ch((i + 1).min(n - 1), s).and_then(|x| attack_name(&x.anim)))
                        .map(|m| m.to_string())
                        .unwrap_or_else(|| "attack".into()),
                    ST_DEAD => continue,
                    _ if stunned(c) => "hit on ledge".into(),
                    _ if (i..(i + 12).min(n)).any(|j| ch(j, s).is_some_and(|x| matches!(x.state, 10 | 11))) => {
                        "drop + double jump".to_string()
                    }
                    _ => "drop".to_string(),
                };
                ledge.push(LedgeAction { slot: s, frame: i, option, punished: got_hit_within(90) });
            }
        }
    }

    // ---- missed punishes / better moves (need reach data)
    let mut missed_punishes = Vec::new();
    let mut better_moves = Vec::new();
    if let Some(reach) = reach {
        for &s in &slots {
            let me_char = fighter_char(t, s);
            let moves = reach.moves(&me_char);
            if moves.is_empty() {
                continue;
            }
            for &o in slots.iter().filter(|o| **o != s) {
                // windows where the opponent is stuck
                let mut i = go_frame.max(1);
                while i < n {
                    let (Some(op), Some(oc), Some(me)) = (ch(i - 1, o), ch(i, o), ch(i, s)) else {
                        i += 1;
                        continue;
                    };
                    let start = oc.state != op.state || oc.state_timer < op.state_timer;
                    // how long they actually stayed stuck (measured, not
                    // assumed: whiff lag etc. are already in it)
                    let window = if start && matches!(oc.state, ST_LANDING_LAG | ST_KNOCKDOWN | ST_PARRY_STUN) {
                        (i..n).take_while(|&j| ch(j, o).is_some_and(|x| x.state == oc.state)).count() as i64
                    } else {
                        0
                    };
                    if window < 8 || stunned(me) || me.state == ST_ATTACK || me.state == ST_DEAD {
                        i += 1;
                        continue;
                    }
                    let face = if oc.x >= me.x { 1.0 } else { -1.0 };
                    let rel = ((oc.x - me.x) * face, oc.y - me.y);
                    let opts = fitting_moves(reach, &me_char, &moves, rel, window, me.grounded);
                    let hit_soon = hits
                        .iter()
                        .any(|h| h.attacker == s && h.defender == o && h.frame >= i && h.frame <= i + window as usize + 12);
                    if !opts.is_empty() && !hit_soon {
                        missed_punishes.push(MissedPunish {
                            slot: s,
                            frame: i,
                            window,
                            opponent_was: match oc.state {
                                ST_KNOCKDOWN => "missed tech".to_string(),
                                ST_PARRY_STUN => "parried".to_string(),
                                _ => ch((i + 2).min(n - 1), o).map(|x| short_anim(&x.anim).to_string()).unwrap_or_default(),
                            },
                            rel,
                            options: opts,
                        });
                        i += window as usize;
                    }
                    i += 1;
                }
                // whiffed moves another move would have covered
                let mut i = go_frame.max(1);
                while i < n {
                    let (Some(p), Some(c)) = (ch(i - 1, s), ch(i, s)) else {
                        i += 1;
                        continue;
                    };
                    let Some(mv) = attack_name(&c.anim) else {
                        i += 1;
                        continue;
                    };
                    if attack_name(&p.anim) == Some(mv) || mv.contains("Throw") || mv.starts_with("Ledge") {
                        i += 1;
                        continue;
                    }
                    let mut end = i;
                    while end + 1 < n && ch(end + 1, s).and_then(|x| attack_name(&x.anim)) == Some(mv) {
                        end += 1;
                    }
                    let landed = hits.iter().any(|h| h.attacker == s && h.frame >= i && h.frame <= end + 5);
                    let Some(oc) = ch(i, o) else {
                        i = end + 1;
                        continue;
                    };
                    let face = if c.facing < 0 { -1.0 } else { 1.0 };
                    let rel = ((oc.x - c.x) * face, oc.y - c.y);
                    if !landed && reach.bx(&me_char, mv).is_some() && !reach.covers(&me_char, mv, rel) {
                        let su = startup(&me_char, mv).unwrap_or(12);
                        let instead: Vec<String> = moves
                            .iter()
                            .filter(|m| m.as_str() != mv && !m.contains("Special") && !m.contains("Throw"))
                            .filter(|m| reach.covers(&me_char, m, rel))
                            .filter(|m| startup(&me_char, m).is_some_and(|x| x <= su + 2))
                            .filter(|m| is_aerial(m) == !c.grounded || is_grab(m) && c.grounded)
                            .cloned()
                            .collect();
                        if !instead.is_empty() {
                            better_moves.push(BetterMove {
                                slot: s,
                                frame: i,
                                used: mv.to_string(),
                                instead,
                                opponent_stuck: punished(oc) || matches!(oc.state, ST_LANDING_LAG | ST_ATTACK),
                                rel,
                            });
                        }
                    }
                    i = end + 1;
                }
            }
        }
    }

    // ---- stats
    let mut stats: BTreeMap<usize, PlayerStats> = slots.iter().map(|s| (*s, PlayerStats::default())).collect();
    for h in &hits {
        stats.get_mut(&h.attacker).unwrap().damage_dealt += h.damage;
        stats.get_mut(&h.attacker).unwrap().hits += 1;
        stats.get_mut(&h.defender).unwrap().damage_taken += h.damage;
    }
    for o in &openings {
        stats.get_mut(&o.attacker).unwrap().openings += 1;
    }
    for d in &deaths {
        let st = stats.get_mut(&d.slot).unwrap();
        st.deaths += 1;
        st.death_percents.push(d.percent);
        if let Some(k) = d.killing_hit {
            let a = hits[k].attacker;
            let sa = stats.get_mut(&a).unwrap();
            sa.kills += 1;
            sa.kill_percents.push(d.percent);
        }
    }
    for k in &knockdowns {
        let st = stats.get_mut(&k.slot).unwrap();
        if k.teched {
            st.techs += 1;
        } else {
            st.missed_techs += 1;
        }
    }
    for &s in &slots {
        let mut parries = 0;
        for i in 1..n {
            if let (Some(p), Some(c)) = (ch(i - 1, s), ch(i, s)) {
                // a successful parry puts the attacker in parry stun
                for &o in slots.iter().filter(|o| **o != s) {
                    if let (Some(op), Some(oc)) = (ch(i - 1, o), ch(i, o)) {
                        if oc.state == ST_PARRY_STUN && op.state != ST_PARRY_STUN && (c.state == ST_PARRY || p.state == ST_PARRY) {
                            parries += 1;
                        }
                    }
                }
            }
        }
        let st = stats.get_mut(&s).unwrap();
        st.parries = parries;
        st.damage_per_opening = if st.openings > 0 { st.damage_dealt as f64 / st.openings as f64 } else { 0.0 };
        st.openings_per_kill = (st.kills > 0).then(|| st.openings as f64 / st.kills as f64);
    }

    GameReview {
        stage: t.stage.trim_start_matches("Stage_").trim_end_matches("_C").to_string(),
        fighters: t.fighters.iter().map(|f| (f.slot as usize, f.character.clone(), f.tag.clone())).collect(),
        stage_edge: edge,
        hits,
        openings,
        deaths,
        ledge,
        knockdowns,
        missed_punishes,
        better_moves,
        stats,
        go_frame,
        frame_ms: t.frames.iter().map(|f| f.ms).collect(),
    }
}

/// Moves whose reach covers `rel` and that come out within `window`
/// (aerials from the ground pay ~4 frames of jumpsquat), fastest first.
fn fitting_moves(reach: &Reach, character: &str, moves: &[String], rel: (f64, f64), window: i64, grounded: bool) -> Vec<String> {
    let mut v: Vec<(i64, String)> = moves
        .iter()
        .filter(|m| !m.contains("Throw") && !m.contains("Special") && !m.starts_with("Ledge") && !m.starts_with("Getup"))
        .filter(|m| reach.covers(character, m, rel))
        .filter_map(|m| {
            let su = startup(character, m)?;
            let cost = su + if is_aerial(m) && grounded { 4 } else { 0 };
            (grounded || is_aerial(m)).then_some(())?;
            (cost <= window).then(|| (cost, m.clone()))
        })
        .collect();
    v.sort();
    v.into_iter().map(|(_, m)| m).collect()
}

/// Knockback (speed, angle) as set by the hit at `i`, the angle after
/// hitpause (DI applied), and the stick on hitpause's last frame.
fn kb_info(t: &Timeline, d: usize, i: usize) -> (f64, f64, Option<f64>, Option<(f64, f64)>) {
    let c = t.frames[i].chars[d].as_ref().unwrap();
    let kb = (c.kbx, c.kby);
    let mut j = i;
    while j + 1 < t.frames.len() {
        match t.frames[j + 1].chars[d].as_ref() {
            Some(x) if x.hitpause > 0 => j += 1,
            _ => break,
        }
    }
    let stick = t.frames[j].chars[d].as_ref().map(|x| x.stick);
    let after = t
        .frames
        .get(j + 1)
        .and_then(|f| f.chars[d].as_ref())
        .filter(|x| speed((x.kbx, x.kby)) > 1.0)
        .map(|x| angle((x.kbx, x.kby)));
    (speed(kb), angle(kb), after, stick)
}

// ------------------------------------------------------------------ DI

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum DiVerdict {
    /// Stick near neutral at the end of hitpause.
    None,
    /// Rotated the launch toward the long way to the blast zone.
    Good,
    /// Rotated it the short way (or not usefully).
    Poor,
    /// Spike or straight-up hit, or no post-hitpause reading.
    NotApplicable,
}

/// Survival-DI judgement for a launching hit: low launches (up to 50 degrees
/// above horizontal) survive longer rotated up, high ones (65+) rotated
/// toward horizontal; in between, any rotation counts. An inference from the knockback rotation the replay
/// shows, not the game's own judgement.
pub fn survival_di(h: &Hit) -> (DiVerdict, f64) {
    let Some(st) = h.di_stick else { return (DiVerdict::NotApplicable, 0.0) };
    let Some(after) = h.kb_angle_after else { return (DiVerdict::NotApplicable, 0.0) };
    let mut rot = after - h.kb_angle;
    while rot > 180.0 {
        rot -= 360.0;
    }
    while rot < -180.0 {
        rot += 360.0;
    }
    if speed(st) < 0.3 {
        return (DiVerdict::None, rot);
    }
    // elevation above horizontal, and whether rotation raised it
    let elev = |a: f64| {
        let r = a.to_radians();
        r.sin().atan2(r.cos().abs()).to_degrees()
    };
    let (e0, e1) = (elev(h.kb_angle), elev(after));
    if e0 < 0.0 {
        return (DiVerdict::NotApplicable, rot);
    }
    if e0 <= 50.0 {
        (if e1 > e0 + 1.0 { DiVerdict::Good } else { DiVerdict::Poor }, rot)
    } else if e0 >= 65.0 {
        (if e1 < e0 - 1.0 { DiVerdict::Good } else { DiVerdict::Poor }, rot)
    } else {
        (if (e1 - e0).abs() > 1.0 { DiVerdict::Good } else { DiVerdict::Poor }, rot)
    }
}

// ------------------------------------------------------------------ tests

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replay_decode::timeline::{Fighter, Frame};

    fn cf(x: f64, y: f64, dmg: i64, state: i64, anim: &str) -> CharFrame {
        CharFrame {
            x,
            y,
            vx: 0.0,
            vy: 0.0,
            kbx: 0.0,
            kby: 0.0,
            damage: dmg,
            stocks: Some(3),
            state,
            state_timer: 0,
            anim: format!("/Game/X.AN_Fle_{anim}"),
            window: 0,
            window_timer: 0,
            grounded: true,
            facing: 1,
            hitstun: 0,
            hitpause: 0,
            di_angle: -1,
            last_hit_by: -1,
            last_hit_damage: 0,
            last_hit_attack: 0,
            shield_hp: 50.0,
            intangible: 0,
            invulnerable: 0,
            inputs_down: 0,
            stick: (0.0, 0.0),
            landing_lag: 0,
            entity: 0,
            last_hit_host: -1,
        }
    }

    /// Two fighters; `script(i)` gives (attacker, defender) frames.
    fn timeline(n: usize, mut script: impl FnMut(usize) -> (CharFrame, CharFrame)) -> Timeline {
        Timeline {
            protocol: "x".into(),
            stage: "Stage_Test_C".into(),
            tick_rate: 60,
            fighters: vec![
                Fighter { slot: 0, character: "fleet".into(), tag: Some("A".into()), online_name: None },
                Fighter { slot: 1, character: "burnette".into(), tag: Some("B".into()), online_name: None },
            ],
            frames: (0..n)
                .map(|i| {
                    let (mut a, mut b) = script(i);
                    a.entity = 5;
                    b.entity = 6;
                    Frame { ms: i as f64 * 1000.0 / 60.0, gameplay_frame: i as i64, chars: vec![Some(a), Some(b)] }
                })
                .collect(),
            broken_chunks: 0,
        }
    }

    #[test]
    fn anim_names() {
        assert_eq!(short_anim("/Game/Characters/Fleet/Animation/AN_Fle_FAir.AN_Fle_FAir"), "FAir");
        assert_eq!(attack_name("AN_Fle_FAir"), Some("FAir"));
        assert_eq!(attack_name("AN_Fle_Landing_Lag_FAir"), None);
        assert_eq!(attack_name("AN_Bur_USpecialAir"), Some("USpecialAir"));
        assert_eq!(attack_name("AN_Fle_Dash_Grab"), Some("Dash_Grab"));
        assert_eq!(attack_name("AN_Fle_Grabbed"), None);
        assert_eq!(attack_name("AN_Fle_Dash"), None);
        assert_eq!(startup("fleet", "NAir"), Some(4));
        assert_eq!(startup("burnette", "USpecialAir"), Some(25));
    }

    /// Fleet (slot 0) lands a 2-hit string with a dead frame in between,
    /// then the defender gets free for long enough that the next hit is a
    /// new opening; then a kill.
    #[test]
    fn hits_openings_and_deaths() {
        let t = timeline(400, |i| {
            let mut a = cf(0.0, 0.0, 0, 7, "Dash");
            let mut b = cf(100.0, 0.0, 0, 7, "Dash");
            b.last_hit_by = 0;
            b.last_hit_host = 5;
            let dmg = match i {
                0..=9 => 0,
                10..=29 => 5,
                30..=199 => 12,
                200..=299 => 25,
                _ => 25,
            };
            b.damage = dmg;
            if (10..30).contains(&i) {
                a.anim = "/Game/X.AN_Fle_FAir".into();
                a.state = ST_ATTACK;
                b.state = 31;
                b.hitstun = 30;
            }
            if (30..60).contains(&i) {
                a.anim = "/Game/X.AN_Fle_UAir".into();
                a.state = ST_ATTACK;
                b.state = 33;
            }
            if i == 30 {
                b.kbx = 30.0;
                b.kby = 10.0;
                b.hitpause = 3;
            }
            if (31..33).contains(&i) {
                b.hitpause = 33 - i as i64;
                b.kbx = 30.0;
                b.kby = 10.0;
                b.stick = (0.0, 1.0);
            }
            if i == 33 {
                b.kbx = 26.0;
                b.kby = 16.0;
            }
            if i == 200 {
                a.anim = "/Game/X.AN_Fle_FStrong".into();
                b.state = 33;
            }
            if (200..250).contains(&i) {
                b.state = 33;
                b.x = 100.0 + (i - 200) as f64 * 50.0;
            }
            if i >= 250 {
                b.state = ST_DEAD;
                b.damage = 0;
            }
            (a, b)
        });
        let r = analyze(&t, None);
        let moves: Vec<&str> = r.hits.iter().map(|h| h.mv.as_str()).collect();
        assert_eq!(moves, ["FAir", "UAir", "FStrong"]);
        assert_eq!(r.openings.len(), 2, "{:?}", r.openings);
        assert_eq!(r.openings[0].hits, vec![0, 1]);
        assert_eq!(r.openings[0].damage, 12);
        assert!(r.openings[1].killed);
        assert_eq!(r.deaths.len(), 1);
        assert_eq!(r.deaths[0].percent, 25);
        assert_eq!(r.deaths[0].killing_hit, Some(2));
        assert_eq!(r.stats[&0].kills, 1);
        assert_eq!(r.stats[&0].openings, 2);
        assert_eq!(r.stats[&1].damage_taken, 25);
        // DI: low launch rotated upward by an up-held stick
        let h = &r.hits[1];
        assert_eq!(h.di_stick, Some((0.0, 1.0)));
        assert_eq!(survival_di(h).0, DiVerdict::Good);
    }

    #[test]
    fn projectile_hits_are_named_by_attack_id() {
        let t = timeline(120, |i| {
            let mut a = cf(0.0, 0.0, 0, 7, "Dash");
            let mut b = cf(300.0, 0.0, 0, 7, "Dash");
            b.last_hit_by = 0;
            b.last_hit_attack = 18;
            if (10..20).contains(&i) {
                a.anim = "/Game/X.AN_Fle_DSpecial".into();
                b.last_hit_host = 5;
            }
            if i >= 12 {
                b.damage = 7;
            }
            if i >= 80 {
                b.damage = 14;
                b.last_hit_host = 99; // an arrow
            }
            (a, b)
        });
        let r = analyze(&t, None);
        assert_eq!(r.hits.len(), 2);
        assert_eq!(r.hits[0].mv, "DSpecial");
        assert!(r.hits[1].projectile);
        assert_eq!(r.hits[1].mv, "DSpecial (projectile)");
    }

    #[test]
    fn reach_boxes_need_samples() {
        let mut reach = Reach::default();
        for k in 0..12 {
            reach
                .samples
                .entry(("fleet".into(), "FTilt".into()))
                .or_default()
                .push((80.0 + k as f64 * 5.0, 0.0));
        }
        reach.samples.insert(("fleet".into(), "UAir".into()), vec![(0.0, 150.0); 3]);
        assert!(reach.covers("fleet", "FTilt", (100.0, 0.0)));
        assert!(!reach.covers("fleet", "FTilt", (300.0, 0.0)));
        assert!(reach.bx("fleet", "UAir").is_none(), "too few samples");
        assert_eq!(reach.moves("fleet"), vec!["FTilt".to_string()]);
        // grounded, 12-frame window: FTilt (11f) fits
        assert_eq!(fitting_moves(&reach, "fleet", &reach.moves("fleet"), (100.0, 0.0), 12, true), vec!["FTilt"]);
        assert!(fitting_moves(&reach, "fleet", &reach.moves("fleet"), (100.0, 0.0), 9, true).is_empty());
    }

    #[test]
    fn di_verdicts() {
        let mut h = Hit {
            frame: 0,
            attacker: 0,
            defender: 1,
            mv: "FStrong".into(),
            projectile: false,
            damage: 15,
            percent_after: 120,
            kb_speed: 60.0,
            kb_angle: 30.0,
            kb_angle_after: Some(40.0),
            di_stick: Some((-0.7, 0.7)),
            defender_free_before: 0,
            defender_was: String::new(),
            defender_state: 7,
            defender_xy: (0.0, 0.0),
            attacker_xy: (0.0, 0.0),
        };
        assert_eq!(survival_di(&h).0, DiVerdict::Good);
        h.kb_angle_after = Some(22.0);
        assert_eq!(survival_di(&h).0, DiVerdict::Poor);
        h.di_stick = Some((0.05, 0.0));
        assert_eq!(survival_di(&h).0, DiVerdict::None);
        // a 40-degree kill launch pushed down is the wrong way
        h.kb_angle = 40.0;
        h.kb_angle_after = Some(22.0);
        h.di_stick = Some((0.0, -1.0));
        assert_eq!(survival_di(&h).0, DiVerdict::Poor);
        // mirrored: launched left at 150 degrees, rotated up to 140
        h.di_stick = Some((0.7, 0.7));
        h.kb_angle = 150.0;
        h.kb_angle_after = Some(140.0);
        assert_eq!(survival_di(&h).0, DiVerdict::Good);
        // vertical launch pushed sideways
        h.kb_angle = 85.0;
        h.kb_angle_after = Some(70.0);
        assert_eq!(survival_di(&h).0, DiVerdict::Good);
    }
}

/// Whole-game decode + analysis on real replays when `RIVALS_REPLAY_DIR`
/// points at a folder of them (none are checked in: they hold other
/// players' names). Every finished 1v1 must decode with no broken chunks,
/// and the deaths found must match the stocks the game itself counted.
#[cfg(test)]
mod real_replays {
    use crate::replay_decode::{BuildStore, DecodeError};

    #[test]
    fn deaths_match_stock_counts() {
        let Ok(dir) = std::env::var("RIVALS_REPLAY_DIR") else { return };
        let store = BuildStore::new(None, false);
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let path = e.path();
            if path.extension().and_then(|x| x.to_str()) != Some("rpl") {
                continue;
            }
            let result = match store.decode_file(&path) {
                Err(DecodeError::Unsupported(_)) => continue,
                r => r.unwrap(),
            };
            if !result.finished || result.players.len() != 2 {
                continue;
            }
            let t = store.timeline_file(&path).unwrap();
            assert_eq!(t.broken_chunks, 0, "{}", path.display());
            let r = super::analyze(&t, None);
            let stocks = t.frames.iter().find_map(|f| f.chars.iter().flatten().find_map(|c| c.stocks)).unwrap_or(3);
            for p in &result.players {
                let deaths = r.deaths.iter().filter(|d| d.slot as i64 == p.slot).count() as i64;
                assert_eq!(deaths, stocks - p.stocks.unwrap(), "{} slot {}", path.display(), p.slot);
            }
            eprintln!("{}: {} hits, {} openings, {} deaths", path.display(), r.hits.len(), r.openings.len(), r.deaths.len());
        }
    }
}
