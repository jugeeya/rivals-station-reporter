//! VOD-review analysis over whole-game replay timelines
//! ([`crate::replay_decode::timeline`]): hits, openings (punishes), deaths,
//! DI, techs, ledge options, what got you opened, and missed punishes.
//!
//! Everything here is derived from what the replay records; see
//! `docs/review-knowledge.md` for the game knowledge the rules lean on and
//! for what is inference rather than measurement.
//!
//! Several pieces follow sillypears' Sandbert's Space replay viewer
//! (<https://github.com/sillypears/Sandbert-s-Basement>, `index.html` and
//! `rivals-replay.js`, used with the author's permission): the engine state
//! names (`ERivalsCharacterState`, read from the game's executable), how a
//! hit's DI is read (knockback on the hit frame vs. when it changes after
//! hitpause, the stick on that frame or the one before) and the game's DI
//! limit and rotation formulas, the clock starting at gameplay frame 100, and
//! fast falls / crouch cancels / SDI / kill sparks read from the effects the
//! game spawns.

use std::collections::{BTreeMap, HashMap};

use serde::Serialize;

use crate::replay_decode::timeline::{CharFrame, Timeline};

// ------------------------------------------------------------------ states

// `ERivalsCharacterState` values (see the module docs).
pub const ST_AIRDODGE: i64 = 1;
pub const ST_ATTACK: i64 = 2;
pub const ST_DEAD: i64 = 9;
pub const ST_DJUMP: i64 = 10;
pub const ST_DJUMP_BACK: i64 = 11;
pub const ST_KNOCKDOWN_START: i64 = 47;
pub const ST_KNOCKDOWN: i64 = 48;
pub const ST_LANDING_LAG: i64 = 51;
pub const ST_LEDGE_GRAB: i64 = 53;
pub const ST_LEDGE_HANG: i64 = 54;
pub const ST_LEDGE_JUMP: i64 = 55;
pub const ST_LEDGE_JUMP_START: i64 = 56;
pub const ST_LEDGE_ROLL: i64 = 57;
pub const ST_LEDGE_STAND: i64 = 58;
pub const ST_PARRY: i64 = 59;
pub const ST_PARRY_STUN: i64 = 61;
pub const ST_TUMBLE: i64 = 86;
pub const ST_WAVELAND: i64 = 93;
/// Can't act: ceiling bounce, flinch, grabbed, hitstun (27-35, ending at
/// `HitstunDuration`), knockdown, parry stun, shield break, thrown, wall
/// bounce.
pub const STUN_STATES: &[i64] = &[3, 16, 17, 23, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 47, 48, 49, 61, 70, 71, 85, 90];
/// Getups (neutral, roll forward/back) and techs (ceiling, ground, roll
/// forward/back, wall).
pub const GETUP_STATES: &[i64] = &[20, 21, 22];
pub const TECH_STATES: &[i64] = &[78, 79, 80, 81, 82];
pub const SHIELD_STATES: &[i64] = &[69, 72, 73, 74];
/// Rolls and spot dodge.
pub const DODGE_STATES: &[i64] = &[64, 65, 77];

/// The engine state's name.
pub fn state_name(s: i64) -> &'static str {
    const N: [&str; 99] = [
        "None", "AirDodge", "Attack", "CeilingBounce", "CrouchStart", "Crouch", "CrouchStand", "Dash", "DashStop", "Dead",
        "DoubleJump", "DoubleJumpBackward", "Fall", "FallStart", "Fidget1", "Fidget2", "FlinchLight", "FlinchHeavy", "FullHop",
        "FullHopBackward", "GetupNeutral", "GetupRollForward", "GetupRollBackward", "Grabbed", "GrabbedEscape",
        "GrabbedEscapeJump", "GrabbedHurt", "HitstunBounce", "HitstunBounceLight", "HitstunLand", "HitstunLandLight",
        "HitstunLight", "HitstunMedium", "HitstunHeavy", "HitstunUp", "HitstunDown", "Idle", "ItemPickup", "ItemThrowForward",
        "ItemThrowForwardHard", "ItemThrowUp", "ItemThrowUpHard", "ItemThrowDown", "ItemThrowDownHard", "ItemThrowDash",
        "ItemToss", "JumpSquat", "KnockdownStart", "Knockdown", "KnockdownHurt", "Land", "LandingLag", "LedgeSlip", "LedgeGrab",
        "LedgeHang", "LedgeJump", "LedgeJumpStart", "LedgeRoll", "LedgeStand", "Parry", "ParryFall", "ParryStun", "PlatDrop",
        "Respawn", "RollForward", "RollBackward", "Run", "RunStop", "RunTurn", "Shield", "ShieldBreak", "ShieldBreakStun",
        "ShieldRelease", "ShieldStart", "ShieldStun", "ShortHop", "ShortHopBackward", "SpotDodge", "TechCeiling", "TechGround",
        "TechRollForward", "TechRollBackward", "TechWall", "Teeter", "TeeterStart", "Thrown", "Tumble", "Walk", "WalkStop",
        "WalkTurn", "WallBounce", "WallJump", "WallJumpSquat", "WaveLand", "CubedSpinHorizontal", "CubedSpinVertical",
        "Custom1", "CustomStatus1", "CustomStatus2",
    ];
    usize::try_from(s).ok().and_then(|i| N.get(i)).copied().unwrap_or("?")
}

/// The game's clock starts at this gameplay frame (Sandbert's Space
/// `CLOCK_START_FRAME`).
pub const CLOCK_START_FRAME: i64 = 100;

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
    stunned(c)
        || c.state == ST_TUMBLE
        || c.state == ST_DEAD
        || GETUP_STATES.contains(&c.state)
        || TECH_STATES.contains(&c.state)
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
    /// Left stick the game read for DI (the frame the launch turned, or the
    /// one before: whichever explains the rotation).
    pub di_stick: Option<(f64, f64)>,
    /// The most DI could rotate this launch (degrees), per the game's rule.
    pub max_di: f64,
    /// Landed on the DI frame: the upward knockback was removed, so the
    /// angle doesn't show the DI.
    pub landed: bool,
    /// The game showed a crouch-cancel / SDI indicator for this hit.
    pub crouch_cancel: bool,
    pub sdi: bool,
    /// The game's kill effect on this hit: `"spark"` (strong, survivable)
    /// or `"critical"` (lethal launch).
    pub kill_fx: Option<String>,
    /// Frames the defender could act right before this hit (0 = true combo
    /// or first hit of an opening is not counted).
    pub defender_free_before: usize,
    /// What the defender was doing just before the hit.
    pub defender_was: String,
    pub defender_state: i64,
    pub defender_xy: (f64, f64),
    pub attacker_xy: (f64, f64),
    /// The DI stick relative to the attacker (see [`stick_rel`]): `"away"`,
    /// `"in"`, `"up"`, `"down"`, combinations like `"up-away"`, or `"none"`.
    /// `None` when the DI couldn't be read.
    pub di_rel: Option<String>,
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
    /// What the defender was doing when it started (see [`opening_phase`]):
    /// `"neutral"`, `"scramble"` (he had just hit the attacker), `"ledge /
    /// offstage"`, `"getup"`, `"shield"` or `"landing"` (still airborne
    /// after the attacker's previous hit).
    pub phase: String,
    /// Why it ended: `"killed"`, `"hit back"`, `"stock lost"`, `"game end"`,
    /// or, when the defender got away, `"lag"` (the attacker was still
    /// stuck), `"whiff"`, `"escaped"`, `"too far"` or `"no follow-up"`.
    pub end_reason: String,
    /// The attacker's whiffed follow-up, if any.
    pub end_whiff: Option<String>,
    /// What the defender did first once free, if it was a defensive or
    /// evasive option (airdodge, jump, shield, parry, attack...).
    pub end_escape: Option<String>,
    /// Distance between the two when the defender became free (cm).
    pub end_gap: Option<f64>,
}

/// The first moments after a hit's stun ends: what the defender did with them.
#[derive(Debug, Clone, Serialize)]
pub struct Exit {
    pub slot: usize,
    /// Index into `GameReview::hits` of the hit it follows.
    pub hit: usize,
    /// First frame the defender could act.
    pub frame: usize,
    pub opening: Option<usize>,
    pub airborne: bool,
    /// Average stick over the first 10 frames, relative to the attacker:
    /// `"away"`, `"in"` or `"none"`.
    pub drift: String,
    /// The first thing done within 20 frames (`"airdodge"`, `"double
    /// jump"`, `"jump"`, `"shield"`, `"parry"`, `"dodge"`, `"getup"`,
    /// `"tech"`, `"ledge"`, `"fast fall"`, `"dash"`, an attack name, or
    /// `"nothing"`).
    pub action: String,
    /// Frames until the same attacker hit again in the same opening.
    pub hit_again: Option<usize>,
    /// For airborne exits over the stage: how they came down.
    pub landing: Option<Landing>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Landing {
    /// Options used on the way down, in order (`"airdodge"`, `"double
    /// jump"`, `"fast fall"`, attack names).
    pub options: Vec<String>,
    /// `"landed"`, `"platform"`, `"ledge"`, `"hit"` (hit before landing),
    /// `"offstage"` or `"died"`.
    pub outcome: String,
    pub frames: usize,
    /// Landed and got hit within 45 frames.
    pub punished: bool,
}

/// One trip off the stage.
#[derive(Debug, Clone, Serialize)]
pub struct Recovery {
    pub slot: usize,
    pub start: usize,
    pub end: usize,
    /// `"launched"` (hit in the 2 s before), `"ledge"` (left the ledge) or
    /// `"went out"` (jumped or walked off: an edgeguard attempt or a drop).
    pub started: String,
    /// Specials, double jump, airdodge, wall jump and aerials used, in order.
    pub options: Vec<String>,
    /// Height (cm, stage surface = 0) when first back within reach of the
    /// ledge horizontally, or when grabbing it.
    pub edge_y: Option<f64>,
    pub lowest_y: f64,
    /// `"ledge"`, `"stage"`, `"hit"` or `"died"`.
    pub outcome: String,
    /// The hit that ended it, if `outcome == "hit"`.
    pub hit: Option<usize>,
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
    /// Fast falls (the game's "Fastfall" effect), and how many aerials
    /// landed (landing lag) had a fast fall since leaving the ground.
    pub fast_falls: usize,
    pub aerial_landings: usize,
    pub aerial_landings_fast_fallen: usize,
    /// Hits this player crouch-cancelled / SDI'd (the game's indicators).
    pub crouch_cancels: usize,
    pub sdis: usize,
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
    pub exits: Vec<Exit>,
    pub recoveries: Vec<Recovery>,
    pub stats: BTreeMap<usize, PlayerStats>,
    /// Frame index of the first gameplay frame, and the ms -> timestamp
    /// mapping is `frames[i].ms`.
    pub go_frame: usize,
    pub frame_ms: Vec<f64>,
    /// `GameplayFrame` per timeline frame (the clock runs from
    /// [`CLOCK_START_FRAME`]).
    pub gameplay_frames: Vec<i64>,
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
            // status damage (Zetterburn's burn ticks 1% at a time) has no
            // knockback or hitpause: it isn't a hit
            if c.damage - p.damage <= 1 && c.kbx == 0.0 && c.kby == 0.0 && c.hitpause == 0 {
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
            // the game's own attack enum names it; else what the attacker
            // was seen doing when that attack id hit directly
            let by_id = t
                .attack_names
                .get(c.last_hit_attack as usize)
                .filter(|n| c.last_hit_attack > 0 && !n.is_empty())
                .cloned()
                .or_else(|| {
                    atk_names
                        .get(&(a, c.last_hit_attack))
                        .and_then(|m| m.iter().max_by_key(|(_, n)| **n))
                        .map(|(m, _)| m.clone())
                });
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
                    let k = kb_info(t, d, i);
                    last.kb_speed = k.speed;
                    last.kb_angle = k.angle;
                    last.kb_angle_after = k.after;
                    last.di_stick = k.stick;
                    last.max_di = k.max_di;
                    last.landed = k.landed;
                    last.di_rel = None;
                    let (cc, sdi, kfx) = hit_effects(t, c.entity, i, k.di_frame);
                    last.crouch_cancel |= cc;
                    last.sdi |= sdi;
                    last.kill_fx = kfx.or(last.kill_fx.take());
                    continue;
                }
            }
        }
        let k = kb_info(t, d, i);
        let (crouch_cancel, sdi, kill_fx) = hit_effects(t, c.entity, i, k.di_frame);
        hits.push(Hit {
            frame: i,
            attacker: a,
            defender: d,
            mv,
            projectile,
            damage: c.damage - p.damage,
            percent_after: c.damage,
            kb_speed: k.speed,
            kb_angle: k.angle,
            kb_angle_after: k.after,
            di_stick: k.stick,
            max_di: k.max_di,
            landed: k.landed,
            crouch_cancel,
            sdi,
            kill_fx,
            defender_free_before: free_run[d][i - 1],
            defender_was: short_anim(&p.anim).to_string(),
            defender_state: p.state,
            defender_xy: (p.x, p.y),
            attacker_xy: x.map(|x| (x.x, x.y)).unwrap_or_default(),
            di_rel: None,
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
                openings[*oi].end_reason = "reset".into();
                false
            } else {
                true
            }
        });
        while hi < hits.len() && hits[hi].frame == i {
            let h = &hits[hi];
            if let Some(oi) = open.remove(&(h.defender, h.attacker)) {
                openings[oi].end = i;
                openings[oi].end_reason = "hit back".into();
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
                        phase: String::new(),
                        end_reason: String::new(),
                        end_whiff: None,
                        end_escape: None,
                        end_gap: None,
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
                    openings[oi].end_reason = "killed".into();
                }
                for (_, &oi) in open.iter().filter(|((a, d), _)| *d == s || *a == s) {
                    if openings[oi].end_reason.is_empty() {
                        openings[oi].end = i;
                        openings[oi].end_reason = "stock lost".into();
                    }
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
        openings[oi].end_reason = "game end".into();
    }
    let mut hit_opening: Vec<Option<usize>> = vec![None; hits.len()];
    for (oi, o) in openings.iter().enumerate() {
        for &k in &o.hits {
            hit_opening[k] = Some(oi);
        }
    }
    for h in hits.iter_mut() {
        if let (Some(st), false) = (h.di_stick, h.landed) {
            let dx = h.defender_xy.0 - h.attacker_xy.0;
            let away = if dx.abs() > 1.0 { dx.signum() } else { h.kb_angle.to_radians().cos().signum() };
            h.di_rel = Some(stick_rel(st, away));
        }
    }

    // ---- knockdowns / techs, ledge options
    let mut knockdowns = Vec::new();
    let mut ledge = Vec::new();
    for &s in &slots {
        for i in go_frame.max(1)..n {
            let (Some(p), Some(c)) = (ch(i - 1, s), ch(i, s)) else { continue };
            let got_hit_within = |w: usize| hits.iter().any(|h| h.defender == s && h.frame > i && h.frame <= i + w);
            let tech = TECH_STATES.contains(&c.state);
            let down = |x: i64| matches!(x, ST_KNOCKDOWN_START | ST_KNOCKDOWN | 49) || TECH_STATES.contains(&x);
            if (c.state == ST_KNOCKDOWN_START || tech) && !down(p.state) {
                knockdowns.push(Knockdown { slot: s, frame: i, teched: tech, followed_up: got_hit_within(60) });
            }
            if matches!(p.state, ST_LEDGE_HANG | ST_LEDGE_GRAB) && !matches!(c.state, ST_LEDGE_HANG | ST_LEDGE_GRAB) {
                let option = match c.state {
                    ST_LEDGE_JUMP | ST_LEDGE_JUMP_START => "jump".to_string(),
                    ST_LEDGE_ROLL => "roll".to_string(),
                    ST_LEDGE_STAND => "getup".to_string(),
                    ST_ATTACK => attack_name(&c.anim)
                        .or_else(|| ch((i + 1).min(n - 1), s).and_then(|x| attack_name(&x.anim)))
                        .map(|m| m.to_string())
                        .unwrap_or_else(|| "attack".into()),
                    ST_DEAD => continue,
                    _ if stunned(c) => "hit on ledge".into(),
                    _ if (i..(i + 12).min(n)).any(|j| ch(j, s).is_some_and(|x| matches!(x.state, ST_DJUMP | ST_DJUMP_BACK))) => {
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
                    let stuck = |x: i64| match oc.state {
                        ST_KNOCKDOWN_START | ST_KNOCKDOWN => matches!(x, ST_KNOCKDOWN_START | ST_KNOCKDOWN),
                        _ => x == oc.state,
                    };
                    let window = if start && matches!(oc.state, ST_LANDING_LAG | ST_KNOCKDOWN_START | ST_PARRY_STUN) {
                        (i..n).take_while(|&j| ch(j, o).is_some_and(|x| stuck(x.state))).count() as i64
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
                                ST_KNOCKDOWN_START => "missed tech".to_string(),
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

    // ---- exits from stun, landings, recoveries
    let ff_frames: HashMap<usize, Vec<usize>> = slots
        .iter()
        .map(|&s| {
            let ent: std::collections::HashSet<i64> = (0..n).filter_map(|i| ch(i, s).map(|c| c.entity)).collect();
            (s, t.effects.iter().filter(|e| e.name == "Fastfall" && ent.contains(&e.host)).map(|e| e.frame).collect())
        })
        .collect();
    let offstage = |c: &CharFrame| !c.grounded && (c.x.abs() > edge + 20.0 || c.y < -150.0);
    let on_ledge = |st: i64| matches!(st, ST_LEDGE_GRAB | ST_LEDGE_HANG);
    let mut exits: Vec<Exit> = Vec::new();
    for (k, h) in hits.iter().enumerate() {
        let (a, d) = (h.attacker, h.defender);
        let next_on_d = hits[k + 1..].iter().find(|x| x.defender == d).map(|x| x.frame).unwrap_or(n);
        let Some(f) = (h.frame + 1..next_on_d.min(h.frame + 400).min(n))
            .find(|&j| free_run[d][j] >= 1 && ch(j, d).is_some_and(|c| c.state != ST_DEAD))
        else {
            continue;
        };
        let Some(c) = ch(f, d) else { continue };
        let away = ch(f, a).map(|x| if (c.x - x.x).abs() > 1.0 { (c.x - x.x).signum() } else { 0.0 }).unwrap_or(0.0);
        let win = f..(f + 10).min(next_on_d).min(n);
        let sx: Vec<f64> = win.clone().filter_map(|j| ch(j, d).map(|x| x.stick.0)).collect();
        let mean = if sx.is_empty() { 0.0 } else { sx.iter().sum::<f64>() / sx.len() as f64 };
        let drift = if away == 0.0 || mean.abs() < 0.3 { "none" } else if mean.signum() == away { "away" } else { "in" };
        let ff = &ff_frames[&d];
        let act_of = |j: usize, x: &CharFrame| -> Option<String> {
            Some(match x.state {
                ST_AIRDODGE => "airdodge".into(),
                ST_DJUMP | ST_DJUMP_BACK => "double jump".into(),
                18 | 19 | 46 | 75 | 76 => "jump".into(),
                ST_PARRY => "parry".into(),
                ST_LEDGE_GRAB | ST_LEDGE_HANG => "ledge".into(),
                7 | 8 | 66 | 67 | 68 | 89 => "dash".into(),
                _ if SHIELD_STATES.contains(&x.state) => "shield".into(),
                _ if DODGE_STATES.contains(&x.state) => "dodge".into(),
                _ if GETUP_STATES.contains(&x.state) => "getup".into(),
                _ if TECH_STATES.contains(&x.state) => "tech".into(),
                _ => {
                    if let Some(m) = attack_name(&x.anim) {
                        m.to_string()
                    } else if ff.contains(&j) {
                        "fast fall".into()
                    } else {
                        return None;
                    }
                }
            })
        };
        let action = (f..(f + 20).min(next_on_d).min(n))
            .find_map(|j| ch(j, d).and_then(|x| act_of(j, x)))
            .unwrap_or_else(|| "nothing".into());
        let hit_again = hits[k + 1..]
            .iter()
            .position(|x| x.defender == d)
            .map(|p| k + 1 + p)
            .filter(|&q| hits[q].attacker == a && hit_opening[q].is_some() && hit_opening[q] == hit_opening[k])
            .map(|q| hits[q].frame.saturating_sub(f));
        let landing = (!c.grounded && c.x.abs() <= edge && c.y > -30.0 && !on_ledge(c.state)).then(|| {
            let mut options: Vec<String> = Vec::new();
            let mut outcome = "died".to_string();
            let mut end = f;
            for j in f..(f + 400).min(n) {
                let Some(x) = ch(j, d) else { break };
                end = j;
                if j > f && ch(j - 1, d).is_some_and(|p| x.damage > p.damage) {
                    outcome = "hit".into();
                    break;
                }
                if x.state == ST_DEAD {
                    break;
                }
                if on_ledge(x.state) {
                    outcome = "ledge".into();
                    break;
                }
                if x.grounded {
                    outcome = if x.y > 30.0 { "platform".into() } else { "landed".into() };
                    break;
                }
                if offstage(x) {
                    outcome = "offstage".into();
                    break;
                }
                if let Some(o) = act_of(j, x).filter(|o| !matches!(o.as_str(), "nothing" | "ledge" | "dash")) {
                    if options.last() != Some(&o) {
                        options.push(o);
                    }
                }
            }
            let punished = matches!(outcome.as_str(), "landed" | "platform")
                && hits.iter().any(|x| x.defender == d && x.frame > end && x.frame <= end + 45);
            Landing { options, outcome, frames: end - f, punished }
        });
        exits.push(Exit {
            slot: d,
            hit: k,
            frame: f,
            opening: hit_opening[k],
            airborne: !c.grounded,
            drift: drift.into(),
            action,
            hit_again,
            landing,
        });
    }

    let mut recoveries: Vec<Recovery> = Vec::new();
    for &s in &slots {
        let mut cur: Option<Recovery> = None;
        for i in go_frame.max(1)..n {
            let Some(c) = ch(i, s) else { continue };
            match cur.as_mut() {
                None => {
                    if offstage(c) && !stunned(c) && !on_ledge(c.state) && c.state != ST_DEAD {
                        let launched = hits.iter().any(|h| h.defender == s && h.frame <= i && i - h.frame <= 120);
                        let from_ledge = (i.saturating_sub(40)..i).any(|j| ch(j, s).is_some_and(|x| on_ledge(x.state)));
                        cur = Some(Recovery {
                            slot: s,
                            start: i,
                            end: i,
                            started: if launched { "launched" } else if from_ledge { "ledge" } else { "went out" }.into(),
                            options: Vec::new(),
                            edge_y: None,
                            lowest_y: c.y,
                            outcome: String::new(),
                            hit: None,
                        });
                    }
                }
                Some(r) => {
                    r.end = i;
                    r.lowest_y = r.lowest_y.min(c.y);
                    let p = ch(i - 1, s).unwrap_or(c);
                    if r.edge_y.is_none() && (c.x.abs() <= edge + 30.0 || on_ledge(c.state)) {
                        r.edge_y = Some(c.y);
                    }
                    let opt = match c.state {
                        ST_DJUMP | ST_DJUMP_BACK => Some("double jump".to_string()),
                        ST_AIRDODGE => Some("airdodge".into()),
                        _ if short_anim(&c.anim).starts_with("WallJump") => Some("wall jump".into()),
                        _ => attack_name(&c.anim).map(str::to_string),
                    };
                    if let Some(o) = opt {
                        if r.options.last() != Some(&o) {
                            r.options.push(o);
                        }
                    }
                    let got_hit = (c.damage > p.damage)
                        .then(|| hits.iter().rposition(|h| h.defender == s && h.frame <= i && i - h.frame <= 3))
                        .flatten();
                    let outcome = if let Some(h) = got_hit {
                        r.hit = Some(h);
                        Some("hit")
                    } else if c.state == ST_DEAD {
                        Some("died")
                    } else if on_ledge(c.state) {
                        Some("ledge")
                    } else if c.grounded {
                        Some("stage")
                    } else {
                        None
                    };
                    if let Some(o) = outcome {
                        r.outcome = o.into();
                        let r = cur.take().unwrap();
                        // a hit in the first half second with nothing tried
                        // yet is his combo carrying on, not a recovery
                        let combo = r.outcome == "hit" && r.end - r.start < 30 && r.options.is_empty();
                        if !combo && (r.end - r.start >= 20 || matches!(r.outcome.as_str(), "hit" | "died")) {
                            recoveries.push(r);
                        }
                    }
                }
            }
        }
    }

    // ---- where each opening started, and why it ended
    for o in openings.iter_mut() {
        o.phase = opening_phase(t, &hits, o, edge).into();
        if o.end_reason != "reset" {
            continue;
        }
        let (a, d) = (o.attacker, o.defender);
        let last = &hits[*o.hits.last().unwrap()];
        let ex = exits.iter().find(|e| e.hit == *o.hits.last().unwrap());
        let f = ex.map(|e| e.frame).unwrap_or(last.frame + 1);
        // first frame of the attack animation the attacker is in at `j`
        // (same move name back to back counts as one, so multi-window moves
        // and throws with a projectile finisher aren't split)
        let inst = |j: usize| -> Option<usize> {
            let mv = ch(j, a).and_then(|x| attack_name(&x.anim))?;
            let mut m0 = j;
            while m0 > 0 && ch(m0 - 1, a).and_then(|x| attack_name(&x.anim)) == Some(mv) {
                m0 -= 1;
            }
            Some(m0)
        };
        // the attacker still stuck in their own move or landing lag
        let busy = |j: usize| {
            ch(j, a).is_some_and(|x| stunned(x) || x.state == ST_LANDING_LAG || inst(j).is_some_and(|m0| m0 <= last.frame))
        };
        let lag = (f..(f + 60).min(n)).take_while(|&j| busy(j)).count();
        // an attack by the attacker started after the last hit that hit nothing
        let mut whiff = None;
        let mut j = last.frame + 1;
        while j < (f + 40).min(n) {
            if let (Some(x), Some(m0)) = (ch(j, a), inst(j)) {
                if m0 == j && m0 > last.frame {
                    let mv = attack_name(&x.anim).unwrap_or("?");
                    let mut e = j;
                    while e + 1 < n && inst(e + 1) == Some(m0) {
                        e += 1;
                    }
                    if !hits.iter().any(|h| h.attacker == a && h.defender == d && h.frame >= j && h.frame <= e + 5) {
                        whiff = Some(mv.to_string());
                        break;
                    }
                    j = e;
                }
            }
            j += 1;
        }
        let escape = ex.map(|e| e.action.clone()).filter(|x| !matches!(x.as_str(), "nothing" | "fast fall" | "dash" | "getup"));
        let gap = match (ch(f, a), ch(f, d)) {
            (Some(x), Some(y)) => {
                let rel = ((y.x - x.x).abs(), y.y - x.y);
                o.end_gap = Some(speed(rel));
                let ach = fighter_char(t, a);
                match reach {
                    Some(r) if !r.moves(&ach).is_empty() => !r
                        .moves(&ach)
                        .iter()
                        .filter(|m| !m.contains("Throw") && !m.contains("Special") && !m.starts_with("Ledge") && !m.starts_with("Getup"))
                        .any(|m| r.covers(&ach, m, rel)),
                    _ => speed(rel) > 350.0,
                }
            }
            _ => false,
        };
        o.end_reason = if lag > 10 {
            "lag"
        } else if whiff.is_some() {
            "whiff"
        } else if escape.is_some() {
            "escaped"
        } else if gap {
            "too far"
        } else {
            "no follow-up"
        }
        .into();
        o.end_whiff = whiff;
        o.end_escape = escape;
    }

    // ---- stats
    let mut stats: BTreeMap<usize, PlayerStats> = slots.iter().map(|s| (*s, PlayerStats::default())).collect();
    for h in &hits {
        let d = stats.get_mut(&h.defender).unwrap();
        d.crouch_cancels += h.crouch_cancel as usize;
        d.sdis += h.sdi as usize;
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
        // effects attached to this fighter
        let ent: std::collections::HashSet<i64> = (0..n).filter_map(|i| ch(i, s).map(|c| c.entity)).collect();
        let ff: Vec<usize> = t.effects.iter().filter(|e| e.name == "Fastfall" && ent.contains(&e.host)).map(|e| e.frame).collect();
        let mut landings = (0, 0);
        for i in 1..n {
            let (Some(p), Some(c)) = (ch(i - 1, s), ch(i, s)) else { continue };
            if c.state == ST_LANDING_LAG && p.state != ST_LANDING_LAG {
                let air_from = (0..i).rev().find(|&j| ch(j, s).is_none_or(|x| x.grounded)).unwrap_or(0);
                landings.0 += 1;
                if ff.iter().any(|&f| f > air_from && f <= i) {
                    landings.1 += 1;
                }
            }
        }
        let st = stats.get_mut(&s).unwrap();
        st.fast_falls = ff.len();
        st.aerial_landings = landings.0;
        st.aerial_landings_fast_fallen = landings.1;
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
        exits,
        recoveries,
        stats,
        go_frame,
        frame_ms: t.frames.iter().map(|f| f.ms).collect(),
        gameplay_frames: t.frames.iter().map(|f| f.gameplay_frame).collect(),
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

/// The game's indicators around a hit on `entity` landing at frame `i`
/// and launching at `e`: crouch cancel, SDI, and the kill effect (which can
/// show a few frames before the damage does).
fn hit_effects(t: &Timeline, entity: i64, i: usize, e: usize) -> (bool, bool, Option<String>) {
    let near = |name: &str, a: usize, b: usize| {
        t.effects.iter().any(|x| x.host == entity && x.name == name && x.frame >= a && x.frame <= b)
    };
    let (a, b) = (i.saturating_sub(8), e.max(i) + 2);
    let kill = if near("Critical Hit Effect", a, b) {
        Some("critical".to_string())
    } else if near("Strong Hit Effect", a, b) {
        Some("spark".to_string())
    } else {
        None
    };
    (near("Crouch Cancel", a, b), near("SSDI", a, b), kill)
}

struct KbInfo {
    speed: f64,
    angle: f64,
    after: Option<f64>,
    stick: Option<(f64, f64)>,
    max_di: f64,
    landed: bool,
    /// Frame the launch turned (DI applied).
    di_frame: usize,
}

fn ang_norm(a: f64) -> f64 {
    ((a + 180.0) % 360.0 + 360.0) % 360.0 - 180.0
}

/// The most DI can rotate a launch at `a0` degrees, from the game's
/// executable via Sandbert's Space (`maxDI`): 18 degrees, up to 24 for
/// launches near straight down, +3 per repeat of the same attack (0-2).
pub fn max_di(a0: f64, dup: i64) -> f64 {
    let v = ang_norm(270.0 - a0).abs().clamp(70.0, 90.0);
    18.0 + (6.0 - (v - 70.0) * 0.3) + 3.0 * dup.clamp(0, 2) as f64
}

/// The rotation the game applies for a stick (Sandbert's Space `diShift`,
/// without DI Assist): the stick's share is sin² of its angle to the launch,
/// full at 90% tilt.
pub fn di_shift(a0: f64, stick: (f64, f64), m: f64) -> f64 {
    let mag = ((stick.0 * stick.0 + stick.1 * stick.1).sqrt() * 1.11111).clamp(0.0, 1.0);
    if mag == 0.0 {
        return 0.0;
    }
    let s = stick.1.atan2(stick.0).to_degrees();
    let dd = ang_norm(a0 - s);
    let s2 = dd.to_radians().sin().powi(2);
    mag * m * if dd < 0.0 { s2 } else { -s2 }
}

/// Knockback as the hit at `i` set it, and the DI read: the launch angle
/// on the frame it next changes (when hitpause ends), and the stick on that
/// frame or the one or two before, whichever explains the rotation (as
/// Sandbert's Space `computeHits`).
fn kb_info(t: &Timeline, d: usize, i: usize) -> KbInfo {
    let get = |k: usize| t.frames.get(k).and_then(|f| f.chars[d].as_ref());
    let c = get(i).unwrap();
    let pre = (c.kbx, c.kby);
    let a0 = angle(pre);
    let mut e = None;
    for k in i + 1..(i + 90).min(t.frames.len()) {
        let Some(x) = get(k) else { break };
        if x.damage != c.damage {
            break;
        }
        if (x.kbx - pre.0).abs() > 1e-3 || (x.kby - pre.1).abs() > 1e-3 {
            e = Some(k);
            break;
        }
    }
    let mut out = KbInfo { speed: speed(pre), angle: a0, after: None, stick: None, max_di: 18.0, landed: false, di_frame: i };
    let Some(e) = e else { return out };
    let (Some(x), Some(xp)) = (get(e), get(e - 1)) else { return out };
    out.di_frame = e;
    out.max_di = max_di(a0, xp.dup_attack);
    out.landed = !xp.grounded && x.grounded && pre.1 > 0.0 && x.kby.abs() < 1e-3;
    if speed((x.kbx, x.kby)) > 1.0 {
        out.after = Some(angle((x.kbx, x.kby)));
    }
    let want = out.after.map(|a1| ang_norm(a1 - a0)).unwrap_or(0.0);
    let mut best = f64::INFINITY;
    for k in [e - 1, e, e.saturating_sub(2)] {
        if let Some(y) = get(k) {
            let err = (di_shift(a0, y.stick, out.max_di) - want).abs();
            if err < best - 1e-6 {
                best = err;
                out.stick = Some(y.stick);
            }
        }
    }
    out
}

// ------------------------------------------------------------------ DI

/// A stick position relative to the attacker: `away_sign` is the sign of x
/// pointing away from them. `"away"` / `"in"` horizontally, `"up"` /
/// `"down"` vertically, joined (`"up-away"`); `"none"` near neutral.
pub fn stick_rel(stick: (f64, f64), away_sign: f64) -> String {
    let (x, y) = stick;
    if (x * x + y * y).sqrt() < 0.3 {
        return "none".into();
    }
    let h = if x.abs() < 0.3 { "" } else if x.signum() == away_sign { "away" } else { "in" };
    let v = if y > 0.3 { "up" } else if y < -0.3 { "down" } else { "" };
    [v, h].iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join("-")
}

/// What the defender was doing when an opening started, looking back from
/// its first hit: `"scramble"` if he had hit the attacker in the second
/// before, `"ledge / offstage"` if he was off the stage or on the ledge in
/// the second before, `"getup"` after a knockdown or tech, `"shield"` if he
/// was shielding, `"landing"` if he hadn't touched the ground since the
/// attacker's previous hit (within 4 s), else `"neutral"`.
pub fn opening_phase(t: &Timeline, hits: &[Hit], o: &Opening, edge: f64) -> &'static str {
    let (a, d, i) = (o.attacker, o.defender, o.start);
    let ch = |j: usize| t.frames.get(j).and_then(|f| f.chars.get(d)).and_then(|c| c.as_ref());
    let look = |w: usize, f: &dyn Fn(&CharFrame) -> bool| (i.saturating_sub(w)..i).any(|j| ch(j).is_some_and(f));
    if hits.iter().any(|h| h.attacker == d && h.defender == a && h.frame < i && i - h.frame <= 60) {
        return "scramble";
    }
    if look(60, &|c| {
        (!c.grounded && (c.x.abs() > edge + 20.0 || c.y < -150.0)) || matches!(c.state, ST_LEDGE_GRAB | ST_LEDGE_HANG)
    }) {
        return "ledge / offstage";
    }
    if look(40, &|c| {
        GETUP_STATES.contains(&c.state) || TECH_STATES.contains(&c.state) || matches!(c.state, ST_KNOCKDOWN_START | ST_KNOCKDOWN | 49)
    }) {
        return "getup";
    }
    if look(8, &|c| SHIELD_STATES.contains(&c.state)) {
        return "shield";
    }
    if let Some(prev) = hits.iter().rev().find(|h| h.attacker == a && h.defender == d && h.frame < i) {
        if i - prev.frame <= 240 && (prev.frame..i).all(|j| ch(j).is_some_and(|c| !c.grounded)) {
            return "landing";
        }
    }
    "neutral"
}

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
    if h.landed {
        return (DiVerdict::NotApplicable, 0.0);
    }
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
pub(crate) mod tests {
    use super::*;
    use crate::replay_decode::timeline::{Fighter, Frame};

    pub(crate) fn cf(x: f64, y: f64, dmg: i64, state: i64, anim: &str) -> CharFrame {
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
            dup_attack: 0,
        }
    }

    /// Two fighters; `script(i)` gives (attacker, defender) frames.
    pub(crate) fn timeline(n: usize, mut script: impl FnMut(usize) -> (CharFrame, CharFrame)) -> Timeline {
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
            effects: Vec::new(),
            attack_names: Vec::new(),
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

    /// One 5% hit at frame 10 (stun to frame 30); then `after(i, a, b)`
    /// scripts the rest.
    fn one_hit(n: usize, mut after: impl FnMut(usize, &mut CharFrame, &mut CharFrame)) -> GameReview {
        let t = timeline(n, |i| {
            let mut a = cf(0.0, 0.0, 0, 36, "Idle");
            let mut b = cf(100.0, 0.0, 0, 36, "Idle");
            b.last_hit_by = 0;
            b.last_hit_host = 5;
            if i >= 10 {
                b.damage = 5;
            }
            if (8..20).contains(&i) {
                a.anim = "/Game/X.AN_Fle_FTilt".into();
                a.state = ST_ATTACK;
            }
            if (10..30).contains(&i) {
                b.state = 31;
                b.hitstun = 20;
            }
            after(i, &mut a, &mut b);
            (a, b)
        });
        analyze(&t, None)
    }

    #[test]
    fn burn_ticks_are_not_hits() {
        let t = timeline(200, |i| {
            let a = cf(0.0, 0.0, 0, 36, "Idle");
            let mut b = cf(100.0, 0.0, (i / 30) as i64, 36, "Idle");
            b.last_hit_by = 0;
            (a, b)
        });
        assert!(analyze(&t, None).hits.is_empty());
    }

    #[test]
    fn stick_relative_to_attacker() {
        assert_eq!(stick_rel((0.0, 0.0), 1.0), "none");
        assert_eq!(stick_rel((1.0, 0.0), 1.0), "away");
        assert_eq!(stick_rel((1.0, 0.0), -1.0), "in");
        assert_eq!(stick_rel((-0.7, 0.7), 1.0), "up-in");
        assert_eq!(stick_rel((0.7, -0.7), 1.0), "down-away");
    }

    #[test]
    fn opening_ends_on_a_whiffed_follow_up() {
        let r = one_hit(150, |i, a, _| {
            if (40..60).contains(&i) {
                a.anim = "/Game/X.AN_Fle_UTilt".into();
                a.state = ST_ATTACK;
            }
        });
        assert_eq!(r.openings.len(), 1);
        let o = &r.openings[0];
        assert_eq!(o.phase, "neutral");
        assert_eq!(o.end_reason, "whiff");
        assert_eq!(o.end_whiff.as_deref(), Some("UTilt"));
        let e = &r.exits[0];
        assert_eq!((e.frame, e.action.as_str(), e.hit_again), (30, "nothing", None));
    }

    #[test]
    fn opening_ends_when_the_defender_escapes() {
        let r = one_hit(150, |i, _, b| {
            if (32..50).contains(&i) {
                b.state = ST_AIRDODGE;
                b.grounded = false;
                b.y = 50.0;
                b.stick = (1.0, 0.0);
            }
        });
        let o = &r.openings[0];
        assert_eq!(o.end_reason, "escaped");
        assert_eq!(o.end_escape.as_deref(), Some("airdodge"));
    }

    #[test]
    fn recovery_from_a_launch() {
        // the stage edge is where fighters stood (x = 100); after the hit
        // the defender is out at x = 400, double jumps, then grabs the ledge
        let r = one_hit(200, |i, _, b| {
            if (10..120).contains(&i) {
                b.grounded = false;
                b.x = 400.0;
                b.y = -50.0;
            }
            if (60..70).contains(&i) {
                b.state = ST_DJUMP;
            }
            if i >= 120 {
                b.state = ST_LEDGE_HANG;
                b.x = 110.0;
                b.grounded = false;
            }
        });
        assert_eq!(r.recoveries.len(), 1, "{:?}", r.recoveries);
        let x = &r.recoveries[0];
        assert_eq!((x.started.as_str(), x.outcome.as_str()), ("launched", "ledge"));
        assert_eq!(x.options, vec!["double jump"]);
        assert_eq!(r.openings[0].phase, "neutral");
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
    fn di_limits_and_rotation() {
        // 18 degrees for most launches, 24 straight down, +3 per repeat
        assert!((max_di(45.0, 0) - 18.0).abs() < 1e-9);
        assert!((max_di(270.0, 0) - 24.0).abs() < 1e-9);
        assert!((max_di(45.0, 2) - 24.0).abs() < 1e-9);
        assert!((max_di(45.0, 7) - 24.0).abs() < 1e-9, "repeats cap at 2");
        // full perpendicular stick rotates by the max, toward the stick
        assert!((di_shift(0.0, (0.0, 1.0), 18.0) - 18.0).abs() < 1e-9);
        assert!((di_shift(0.0, (0.0, -1.0), 18.0) + 18.0).abs() < 1e-9);
        // along the launch: nothing; neutral: nothing
        assert!(di_shift(0.0, (1.0, 0.0), 18.0).abs() < 1e-9);
        assert_eq!(di_shift(30.0, (0.0, 0.0), 18.0), 0.0);
        // half tilt: half the share
        assert!((di_shift(0.0, (0.0, 0.45), 18.0) - 9.0).abs() < 1e-3);
    }

    /// Crouch cancels and fast falls come from the game's own effects.
    #[test]
    fn effects_become_events() {
        use crate::replay_decode::timeline::Effect;
        let mut t = timeline(200, |i| {
            let a = cf(0.0, 0.0, 0, 7, "Dash");
            let mut b = cf(80.0, 0.0, 0, 7, "Dash");
            b.last_hit_by = 0;
            b.last_hit_host = 5;
            if i >= 20 {
                b.damage = 8;
            }
            if (20..23).contains(&i) {
                b.kbx = 5.0;
                b.kby = 5.0;
                b.hitpause = 23 - i as i64;
            }
            // fleet jumps at 100, lands an aerial at 140
            let mut a = a;
            if (100..140).contains(&i) {
                a.grounded = false;
                a.state = 12;
            }
            if (140..150).contains(&i) {
                a.state = ST_LANDING_LAG;
            }
            (a, b)
        });
        t.effects = vec![
            Effect { frame: 21, name: "Crouch Cancel".into(), host: 6, xy: None },
            Effect { frame: 120, name: "Fastfall".into(), host: 5, xy: None },
        ];
        let r = analyze(&t, None);
        assert!(r.hits[0].crouch_cancel);
        assert_eq!(r.stats[&1].crouch_cancels, 1);
        assert_eq!(r.stats[&0].fast_falls, 1);
        assert_eq!((r.stats[&0].aerial_landings, r.stats[&0].aerial_landings_fast_fallen), (1, 1));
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
            max_di: 18.0,
            landed: false,
            crouch_cancel: false,
            sdi: false,
            kill_fx: None,
            defender_free_before: 0,
            defender_was: String::new(),
            defender_state: 7,
            defender_xy: (0.0, 0.0),
            attacker_xy: (0.0, 0.0),
            di_rel: None,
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
