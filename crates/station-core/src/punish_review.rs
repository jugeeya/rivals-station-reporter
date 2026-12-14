//! Punish and shield analysis on frame data measured from the replays
//! themselves.
//!
//! The replay records every fighter's state and `StateTimer` on every
//! frame, so frame data doesn't have to come from a wiki: a move's startup
//! is the `StateTimer` it has when its hits land (plus one), a character's
//! jumpsquat is how long `JumpSquat` lasts, and a move's reach is how far
//! apart the two fighters were when it connected. [`FrameData::learn`]
//! collects these across any number of games.
//!
//! On top of that:
//!
//! - [`shield_hits`]: every attack that hit a shield, with the frame
//!   advantage it actually left (the frame the defender left shieldstun
//!   minus the frame the attacker could act), the out-of-shield options
//!   that would have landed before the attacker could act and were in
//!   range, what each side did next and who landed the next hit.
//! - [`hit_advantage`]: every hit, with its frame advantage (end of the
//!   defender's hitstun minus the attacker's first free frame), the next hit
//!   and whether it was a true combo, and when it wasn't, which moves would
//!   have landed before the defender could act: from where the attacker
//!   stood, and with a dash or drift toward the defender first.
//!
//! Frame numbers follow the usual convention: a move with startup 4 is
//! active on its 4th frame. A frame advantage of -5 means the defender can
//! act 5 frames before the attacker, so any option of 5 frames or faster
//! that reaches is a true punish.

use std::collections::{BTreeMap, HashMap};

use serde::Serialize;

use crate::replay_decode::timeline::{CharFrame, Timeline};
use crate::replay_review::{short_anim, state_name, Hit, ST_ATTACK, ST_LANDING_LAG, STUN_STATES};

pub const ST_FALL: i64 = 12;
pub const ST_FALL_START: i64 = 13;
pub const ST_GRABBED: i64 = 23;
pub const ST_IDLE: i64 = 36;
pub const ST_JUMPSQUAT: i64 = 46;
pub const ST_LAND: i64 = 50;
pub const ST_RUN: i64 = 66;
pub const ST_SHIELD: i64 = 69;
pub const ST_SHIELD_RELEASE: i64 = 72;
pub const ST_SHIELD_START: i64 = 73;
pub const ST_SHIELD_STUN: i64 = 74;

pub const AERIALS: [&str; 5] = ["NAir", "FAir", "BAir", "UAir", "DAir"];
/// Moves considered as follow-ups (specials, throws and ledge/getup
/// options left out).
pub const FOLLOW_UPS: [&str; 15] = [
    "Jab", "FTilt", "UTilt", "DTilt", "Dash_Attack", "Grab", "Dash_Grab", "NAir", "FAir", "BAir", "UAir", "DAir", "UStrong",
    "FStrong", "DStrong",
];
/// How high a short hop has taken the attacker by the time an aerial
/// started from the ground comes out (cm), roughly.
const HOP_RISE: f64 = 60.0;
/// Slack (cm) on the measured reach box's vertical bounds.
const Y_SLACK: f64 = 20.0;
/// How far a jump out of shield rises before the aerial comes out (cm),
/// roughly: targets up to this much above the measured box still count.
const OOS_RISE: f64 = 120.0;

fn is_aerial(mv: &str) -> bool {
    AERIALS.contains(&mv)
}

fn fc(t: &Timeline, i: usize, slot: usize) -> Option<&CharFrame> {
    t.frames.get(i)?.chars.get(slot)?.as_ref()
}

fn char_of(t: &Timeline, slot: usize) -> String {
    t.fighters.iter().find(|f| f.slot as usize == slot).map(|f| f.character.clone()).unwrap_or_default()
}

fn slots(t: &Timeline) -> Vec<usize> {
    t.fighters.iter().map(|f| f.slot as usize).collect()
}

fn pctl(v: &[f64], p: f64) -> f64 {
    let mut v = v.to_vec();
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[((v.len() - 1) as f64 * p).round() as usize]
}

// ------------------------------------------------------------------ frame data

/// Frame data measured from replays. Keys are (character, move).
#[derive(Debug, Clone, Default)]
pub struct FrameData {
    /// `StateTimer` of the attacker on each frame one of its hits, shield
    /// hits or grabs connected, counted.
    pub first_hit: HashMap<(String, String), BTreeMap<i64, usize>>,
    /// (`StateTimer`, |dx|, dy) from the attacker to the target when it
    /// connected.
    pub reach: HashMap<(String, String), Vec<(i64, f64, f64)>>,
    /// Jumpsquat lengths seen, counted.
    pub jumpsquat: HashMap<String, BTreeMap<i64, usize>>,
    /// Per-frame horizontal movement (cm) while running / airborne.
    pub run: HashMap<String, Vec<f64>>,
    pub air: HashMap<String, Vec<f64>>,
}

/// A move's measured startup and reach.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct MoveData {
    pub startup: i64,
    /// 90th percentile of horizontal distance when it connected (cm).
    pub reach_x: f64,
    /// 5th and 95th percentile of the target's height above the attacker.
    pub reach_y0: f64,
    pub reach_y1: f64,
    pub samples: usize,
}

impl FrameData {
    pub const MIN_SAMPLES: usize = 8;

    pub fn learn(&mut self, t: &Timeline) {
        let sl = slots(t);
        let chars: HashMap<usize, String> = sl.iter().map(|s| (*s, char_of(t, *s))).collect();
        for i in 1..t.frames.len() {
            for &d in &sl {
                let (Some(p), Some(c)) = (fc(t, i - 1, d), fc(t, i, d)) else { continue };
                let ch = &chars[&d];
                if p.state == ST_JUMPSQUAT && c.state != ST_JUMPSQUAT {
                    *self.jumpsquat.entry(ch.clone()).or_default().entry(p.state_timer + 1).or_default() += 1;
                }
                let step = (c.x - p.x).abs();
                if c.state == ST_RUN && p.state == ST_RUN && c.grounded {
                    self.run.entry(ch.clone()).or_default().push(step);
                }
                if !c.grounded && !p.grounded && matches!(c.state, ST_FALL | ST_FALL_START) && c.hitpause == 0 {
                    self.air.entry(ch.clone()).or_default().push(step);
                }
                let new_hit = c.hitpause > 0 && p.hitpause == 0;
                let grabbed = c.state == ST_GRABBED && p.state != ST_GRABBED;
                if !new_hit && !grabbed {
                    continue;
                }
                for &o in &sl {
                    if o == d {
                        continue;
                    }
                    let Some(a) = fc(t, i, o) else { continue };
                    if a.state != ST_ATTACK {
                        continue;
                    }
                    // contact, not a projectile: the attacker is in hitlag too
                    if !grabbed && (a.hitpause == 0 || (c.state != ST_SHIELD_STUN && c.last_hit_by != o as i64)) {
                        continue;
                    }
                    let key = (chars[&o].clone(), short_anim(&a.anim).to_string());
                    *self.first_hit.entry(key.clone()).or_default().entry(a.state_timer).or_default() += 1;
                    self.reach.entry(key).or_default().push((a.state_timer, (c.x - a.x).abs(), c.y - a.y));
                }
            }
        }
    }

    pub fn merge(&mut self, o: FrameData) {
        for (k, v) in o.first_hit {
            let e = self.first_hit.entry(k).or_default();
            for (s, n) in v {
                *e.entry(s).or_default() += n;
            }
        }
        for (k, v) in o.jumpsquat {
            let e = self.jumpsquat.entry(k).or_default();
            for (s, n) in v {
                *e.entry(s).or_default() += n;
            }
        }
        for (k, v) in o.reach {
            self.reach.entry(k).or_default().extend(v);
        }
        for (k, v) in o.run {
            self.run.entry(k).or_default().extend(v);
        }
        for (k, v) in o.air {
            self.air.entry(k).or_default().extend(v);
        }
    }

    /// Startup: the earliest `StateTimer` seen on at least 5% of the
    /// move's connections (a stray early one is a glitch or a cancel), plus
    /// one.
    pub fn startup(&self, ch: &str, mv: &str) -> Option<i64> {
        let c = self.first_hit.get(&(ch.to_string(), mv.to_string()))?;
        let tot: usize = c.values().sum();
        if tot < 4 {
            return None;
        }
        let min = ((tot as f64) * 0.05).ceil().max(2.0) as usize;
        c.iter().find(|(_, n)| **n >= min).map(|(s, _)| s + 1)
    }

    /// The last `StateTimer` a move's hits connect on (seen on at least 5%
    /// of them): a move with a late hitbox can still hit someone who acts
    /// out of shield after an earlier one.
    pub fn last_active(&self, ch: &str, mv: &str) -> Option<i64> {
        let c = self.first_hit.get(&(ch.to_string(), mv.to_string()))?;
        let tot: usize = c.values().sum();
        let min = ((tot as f64) * 0.05).ceil().max(2.0) as usize;
        c.iter().rev().find(|(_, n)| **n >= min).map(|(s, _)| *s)
    }

    /// Startup and reach. Reach comes from hits on the move's first three
    /// active frames only, so later hits that carry the attacker forward
    /// (multi-hit jabs, dash attacks) don't stretch it.
    pub fn move_data(&self, ch: &str, mv: &str) -> Option<MoveData> {
        let startup = self.startup(ch, mv)?;
        let r: Vec<&(i64, f64, f64)> = self
            .reach
            .get(&(ch.to_string(), mv.to_string()))?
            .iter()
            .filter(|p| p.0 <= startup + 1)
            .collect();
        if r.len() < Self::MIN_SAMPLES {
            return None;
        }
        let xs: Vec<f64> = r.iter().map(|p| p.1).collect();
        let ys: Vec<f64> = r.iter().map(|p| p.2).collect();
        Some(MoveData {
            startup,
            reach_x: pctl(&xs, 0.9),
            reach_y0: pctl(&ys, 0.05),
            reach_y1: pctl(&ys, 0.95),
            samples: r.len(),
        })
    }

    pub fn jumpsquat(&self, ch: &str) -> i64 {
        self.jumpsquat
            .get(ch)
            .and_then(|m| m.iter().max_by_key(|(_, n)| **n).map(|(s, _)| *s))
            .unwrap_or(4)
    }

    /// Top running / air speed (cm per frame).
    pub fn run_speed(&self, ch: &str) -> f64 {
        self.run.get(ch).filter(|v| v.len() > 20).map(|v| pctl(v, 0.9)).unwrap_or(0.0)
    }
    pub fn air_speed(&self, ch: &str) -> f64 {
        self.air.get(ch).filter(|v| v.len() > 20).map(|v| pctl(v, 0.95)).unwrap_or(0.0)
    }

    /// Out-of-shield options: grab straight from shield, or jump and an
    /// aerial (jumpsquat + startup), as (frames to the first active frame,
    /// name), fastest first.
    pub fn oos(&self, ch: &str) -> Vec<(i64, String)> {
        let mut v = Vec::new();
        if let Some(g) = self.startup(ch, "Grab") {
            v.push((g, "grab".to_string()));
        }
        let js = self.jumpsquat(ch);
        for a in AERIALS {
            if let Some(s) = self.startup(ch, a) {
                v.push((js + s, format!("jump {a}")));
            }
        }
        v.sort();
        v
    }

    pub fn characters(&self) -> Vec<String> {
        let mut v: Vec<String> = self.first_hit.keys().map(|(c, _)| c.clone()).collect();
        v.sort();
        v.dedup();
        v
    }
}

// ------------------------------------------------------------------ actions

/// What a fighter is doing, in a word: the attack's name, or the state's.
pub fn action(t: &Timeline, i: usize, slot: usize) -> String {
    let Some(c) = fc(t, i, slot) else { return "?".into() };
    if c.state == ST_ATTACK {
        // the animation name lags the state by a frame when a move starts
        let a = fc(t, i + 1, slot).filter(|n| n.state == ST_ATTACK).unwrap_or(c);
        return short_anim(&a.anim).to_string();
    }
    match c.state {
        46 | 18 | 19 | 75 | 76 => "jump",
        10 | 11 => "double jump",
        ST_SHIELD | ST_SHIELD_START | ST_SHIELD_STUN => "shield",
        ST_SHIELD_RELEASE => "drop shield",
        59 => "parry",
        64 | 65 => "roll",
        77 => "spot dodge",
        1 => "airdodge",
        93 => "waveland",
        7 | 8 | 66 | 67 | 68 | 87 | 88 | 89 => "move",
        62 => "platform drop",
        4..=6 => "crouch",
        ST_IDLE | ST_FALL | ST_FALL_START | ST_LAND | 14 | 15 => "nothing",
        ST_LANDING_LAG => "landing lag",
        s if STUN_STATES.contains(&s) => "hit",
        s => state_name(s),
    }
    .to_string()
}

/// The first thing `slot` does from frame `from` on that isn't waiting,
/// shielding (when `skip_shield`), or falling: (action, frames it took).
/// "nothing" when there is none within `horizon` frames.
fn first_action(t: &Timeline, slot: usize, from: usize, horizon: usize, skip_shield: bool) -> (String, i64) {
    for j in from..(from + horizon).min(t.frames.len()) {
        let a = action(t, j, slot);
        if a == "nothing" || a == "landing lag" || (skip_shield && a == "shield") {
            continue;
        }
        if a == "jump" {
            // name the jump by the aerial that came out of it, if any
            let aer = (j + 1..(j + 12).min(t.frames.len()))
                .find(|k| fc(t, *k, slot).is_some_and(|c| c.state == ST_ATTACK))
                .map(|k| action(t, k, slot));
            return (aer.map(|m| format!("jump {m}")).unwrap_or_else(|| "jump, no attack".into()), (j - from) as i64);
        }
        return (a, (j - from) as i64);
    }
    ((if skip_shield { "held shield" } else { "nothing" }).to_string(), horizon as i64)
}

/// The next connection between the two fighters from frame `from`: who
/// landed it on whom, whether it was on a shield, on which frame, with what.
#[derive(Debug, Clone, Serialize)]
pub struct Next {
    pub by: usize,
    pub on_shield: bool,
    pub frame: usize,
    pub mv: String,
}

fn next_contact(t: &Timeline, a: usize, b: usize, from: usize, horizon: usize) -> Option<Next> {
    for j in from.max(1)..(from + horizon).min(t.frames.len()) {
        for (v, by) in [(a, b), (b, a)] {
            let (Some(p), Some(c)) = (fc(t, j - 1, v), fc(t, j, v)) else { continue };
            let new_hp = c.hitpause > 0 && p.hitpause == 0;
            let shield = new_hp && c.state == ST_SHIELD_STUN;
            let hit = new_hp && !shield && c.last_hit_by == by as i64;
            let grab = c.state == ST_GRABBED && p.state != ST_GRABBED;
            if shield || hit || grab {
                return Some(Next { by, on_shield: shield, frame: j, mv: action(t, j, by) });
            }
        }
    }
    None
}

// ------------------------------------------------------------------ shield

#[derive(Debug, Clone, Serialize)]
pub struct ShieldHit {
    pub attacker: usize,
    pub defender: usize,
    pub mv: String,
    /// Last frame the move hit the shield (hitlag starts).
    pub frame: usize,
    pub hits: usize,
    /// First frame each can act.
    pub attacker_free: usize,
    pub defender_free: usize,
    /// `defender_free - attacker_free`: negative means the defender acts
    /// first.
    pub advantage: i64,
    /// The defender hit the attacker before the attacker could act (so the
    /// advantage is only a bound).
    pub caught_in_lag: bool,
    /// An aerial that landed: frames still in the air after hitlag, and
    /// whether the attacker was fast falling.
    pub landed: bool,
    pub air_frames: Option<i64>,
    pub fast_fall: bool,
    pub distance: f64,
    /// Frames of the move's active hitboxes still to come when the defender
    /// was free (measured: the latest frame its hits connect on).
    pub lingering: i64,
    /// Out-of-shield options that come out before the attacker can act and
    /// reached, fastest first.
    pub punishes: Vec<String>,
    /// First real action of each after being free (the defender's after
    /// letting go of shield), and how many frames it took.
    pub attacker_next: String,
    pub attacker_delay: i64,
    pub defender_next: String,
    pub defender_delay: i64,
    /// The next connection within a second of either being free.
    pub next: Option<Next>,
}

impl ShieldHit {
    /// The defender hit the attacker within 20 frames of being free, but
    /// only after the attacker could already act.
    pub fn late_punish(&self) -> bool {
        !self.true_punish()
            && self.next.as_ref().is_some_and(|n| n.by == self.defender && !n.on_shield && n.frame <= self.defender_free + 20)
    }

    /// The defender landed the next hit before the attacker could act.
    pub fn true_punish(&self) -> bool {
        self.next.as_ref().is_some_and(|n| n.by == self.defender && !n.on_shield && n.frame <= self.attacker_free)
            || self.caught_in_lag
    }
}

/// Every move instance that hit a shield (projectiles left out: their
/// owner isn't committed to them the same way).
pub fn shield_hits(t: &Timeline, fd: &FrameData) -> Vec<ShieldHit> {
    let sl = slots(t);
    let n = t.frames.len();
    let mut raw: Vec<(usize, usize, String, usize, usize)> = Vec::new(); // attacker, defender, mv, frame, hits
    for i in 1..n {
        for &d in &sl {
            let (Some(p), Some(c)) = (fc(t, i - 1, d), fc(t, i, d)) else { continue };
            if !(c.state == ST_SHIELD_STUN && c.hitpause > 0 && p.hitpause == 0) {
                continue;
            }
            let Some(&o) = sl.iter().find(|s| **s != d) else { continue };
            let Some(a) = fc(t, i, o) else { continue };
            if a.state != ST_ATTACK || a.hitpause == 0 {
                continue;
            }
            let mv = short_anim(&a.anim).to_string();
            if let Some(last) = raw.last_mut() {
                let same = last.0 == o
                    && last.2 == mv
                    && (last.3 + 1..=i).all(|k| {
                        matches!((fc(t, k - 1, o), fc(t, k, o)), (Some(x), Some(y)) if y.state == ST_ATTACK && y.state_timer >= x.state_timer)
                    });
                if same {
                    last.3 = i;
                    last.4 += 1;
                    continue;
                }
            }
            raw.push((o, d, mv, i, 1));
        }
    }

    let mut out = Vec::new();
    for (o, d, mv, i, hits) in raw {
        let mut a_free = None;
        let mut d_free = None;
        let mut caught = false;
        for j in i + 1..(i + 180).min(n) {
            let (Some(a), Some(df)) = (fc(t, j, o), fc(t, j, d)) else { break };
            if d_free.is_none() && df.state != ST_SHIELD_STUN {
                d_free = Some(j);
            }
            if a_free.is_none() {
                let prev = fc(t, j - 1, o).unwrap();
                let in_move = a.state == ST_ATTACK && a.state_timer >= prev.state_timer && prev.state == ST_ATTACK;
                if a.hitpause > 0 && j > i + 1 && !in_move && a.state != ST_LANDING_LAG {
                    caught = true;
                    a_free = Some(j);
                } else if STUN_STATES.contains(&a.state) {
                    caught = true;
                    a_free = Some(j);
                } else if a.hitpause == 0 && !in_move && a.state != ST_LANDING_LAG {
                    a_free = Some(j);
                }
            }
            if a_free.is_some() && d_free.is_some() {
                break;
            }
        }
        let (Some(af), Some(dfr)) = (a_free, d_free) else { continue };
        let adv = dfr as i64 - af as i64;
        let landed = !caught && fc(t, af - 1, o).is_some_and(|c| c.state == ST_LANDING_LAG);
        let air_frames = landed.then(|| {
            let mut k = i;
            while fc(t, k, o).is_some_and(|c| c.hitpause > 0) {
                k += 1;
            }
            let mut l = k;
            while l < af && fc(t, l, o).is_some_and(|c| c.state != ST_LANDING_LAG) {
                l += 1;
            }
            (l - k) as i64
        });
        let ent = fc(t, i, o).map(|c| c.entity).unwrap_or(-1);
        let fast_fall = t.effects.iter().any(|e| e.host == ent && e.name == "Fastfall" && e.frame + 60 >= i && e.frame <= i);
        let (ax, dx) = (fc(t, dfr, o).map(|c| c.x).unwrap_or(0.0), fc(t, dfr, d).map(|c| c.x).unwrap_or(0.0));
        let dch = char_of(t, d);
        // a later hitbox of the same move still to come when he's free
        let lingering = match (fd.last_active(&char_of(t, o), &mv), fc(t, dfr, o)) {
            (Some(last), Some(a)) if !caught && a.state == ST_ATTACK && short_anim(&a.anim) == mv => (last - a.state_timer).max(0),
            _ => 0,
        };
        let mut punishes = Vec::new();
        for (cost, opt) in fd.oos(&dch) {
            if cost > -adv {
                break;
            }
            // the late hitbox comes out first and hits him out of it
            if lingering > 0 && cost > lingering {
                continue;
            }
            let mv = if opt == "grab" { "Grab" } else { opt.trim_start_matches("jump ") };
            let Some(md) = fd.move_data(&dch, mv) else { continue };
            let j = (dfr + cost as usize - 1).min(n - 1);
            let (Some(a), Some(df)) = (fc(t, j, o), fc(t, dfr, d)) else { continue };
            let (ddx, ddy) = ((a.x - df.x).abs(), a.y - df.y);
            let ok = if opt == "grab" {
                ddx <= md.reach_x && a.grounded && ddy >= md.reach_y0 - Y_SLACK && ddy <= md.reach_y1 + Y_SLACK
            } else {
                ddx <= md.reach_x && ddy >= md.reach_y0 - Y_SLACK && ddy <= md.reach_y1 + OOS_RISE
            };
            if ok {
                punishes.push(opt);
            }
        }
        let (an, ad) = if caught { ("hit".to_string(), 0) } else { first_action(t, o, af, 30, false) };
        let (dn, dd) = first_action(t, d, dfr, 45, true);
        let next = next_contact(t, o, d, af.min(dfr), 60);
        out.push(ShieldHit {
            attacker: o,
            defender: d,
            mv,
            frame: i,
            hits,
            attacker_free: af,
            defender_free: dfr,
            advantage: adv,
            caught_in_lag: caught,
            landed,
            air_frames,
            fast_fall,
            distance: (ax - dx).abs(),
            lingering,
            punishes,
            attacker_next: an,
            attacker_delay: ad,
            defender_next: dn,
            defender_delay: dd,
            next,
        });
    }
    out
}

// ------------------------------------------------------------------ hits

#[derive(Debug, Clone, Serialize)]
pub struct HitAdv {
    pub attacker: usize,
    pub defender: usize,
    pub mv: String,
    /// Last frame of the move's hits.
    pub frame: usize,
    pub hits: usize,
    /// Defender's percent before the move.
    pub percent: i64,
    pub attacker_free: usize,
    pub defender_free: usize,
    pub advantage: i64,
    /// The attacker's next move on the defender before the defender hit
    /// back (within 4 s), and whether it landed before the defender could
    /// act.
    pub next: Option<String>,
    pub next_frame: Option<usize>,
    pub true_combo: bool,
    /// The defender went into knockdown before he could act: hitting him
    /// there is a tech chase, not a combo.
    pub knockdown: bool,
    /// Moves that would have landed before the defender could act: from
    /// where the attacker was, and allowing a dash or drift toward the
    /// defender first. Fastest first. Only filled when there was no true
    /// combo.
    pub fits_still: Vec<String>,
    pub fits_moving: Vec<String>,
    /// The defender's DI on this hit, relative to the attacker.
    pub di: Option<String>,
}

/// Hits from `hits` (as [`crate::replay_review::analyze`] found them)
/// grouped into move instances, with frame advantage and follow-ups.
pub fn hit_advantage(t: &Timeline, fd: &FrameData, hits: &[Hit]) -> Vec<HitAdv> {
    let n = t.frames.len();
    // group multi-hit moves
    let mut inst: Vec<(usize, usize, String, usize, usize, i64, Option<String>)> = Vec::new();
    for h in hits.iter().filter(|h| !h.projectile && h.damage > 0) {
        if let Some(l) = inst.last_mut() {
            let same = l.0 == h.attacker
                && l.2 == h.mv
                && (l.3 + 1..=h.frame).all(|k| {
                    matches!((fc(t, k - 1, h.attacker), fc(t, k, h.attacker)), (Some(x), Some(y)) if y.state == ST_ATTACK && y.state_timer >= x.state_timer)
                });
            if same {
                l.3 = h.frame;
                l.4 += 1;
                l.6 = h.di_rel.clone().or(l.6.take());
                continue;
            }
        }
        inst.push((h.attacker, h.defender, h.mv.clone(), h.frame, 1, h.percent_after - h.damage, h.di_rel.clone()));
    }

    let mut out: Vec<HitAdv> = Vec::new();
    for (k, (o, d, mv, i, nh, pct, di)) in inst.iter().cloned().enumerate() {
        let mut a_free = None;
        let mut d_free = None;
        for j in i + 1..(i + 300).min(n) {
            let (Some(a), Some(x)) = (fc(t, j, o), fc(t, j, d)) else { break };
            if d_free.is_none() && x.hitpause == 0 && !STUN_STATES.contains(&x.state) {
                d_free = Some(j);
            }
            if a_free.is_none() {
                let prev = fc(t, j - 1, o).unwrap();
                let in_move = a.state == ST_ATTACK && prev.state == ST_ATTACK && a.state_timer >= prev.state_timer;
                if a.hitpause == 0 && !in_move && a.state != ST_LANDING_LAG {
                    a_free = Some(j);
                }
            }
            if a_free.is_some() && d_free.is_some() {
                break;
            }
        }
        let (Some(af), Some(dfr)) = (a_free, d_free) else { continue };
        // the attacker's next move instance on the same defender, unless the
        // defender hit back first
        let mut next = None;
        for x in inst.iter().skip(k + 1) {
            if x.3 > i + 240 {
                break;
            }
            if x.0 == d {
                break;
            }
            if x.0 == o && x.1 == d {
                next = Some((x.2.clone(), x.3));
                break;
            }
        }
        let true_combo = next.as_ref().is_some_and(|(_, f)| *f <= dfr);
        let knockdown = (i..dfr).any(|j| fc(t, j, d).is_some_and(|x| matches!(x.state, 47 | 48 | 49)));
        let (fits_still, fits_moving) =
            if true_combo || dfr <= af { (Vec::new(), Vec::new()) } else { follow_ups(t, fd, o, d, af, dfr) };
        out.push(HitAdv {
            attacker: o,
            defender: d,
            mv,
            frame: i,
            hits: nh,
            percent: pct,
            attacker_free: af,
            defender_free: dfr,
            advantage: dfr as i64 - af as i64,
            next_frame: next.as_ref().map(|x| x.1),
            next: next.map(|x| x.0),
            true_combo,
            knockdown,
            fits_still,
            fits_moving,
            di,
        });
    }
    out
}

/// Moves of `o` that connect with `d` after `o` is free at `af` and
/// before `d` can act at `dfr`.
fn follow_ups(t: &Timeline, fd: &FrameData, o: usize, d: usize, af: usize, dfr: usize) -> (Vec<String>, Vec<String>) {
    let ch = char_of(t, o);
    let Some(m0) = fc(t, af, o) else { return (Vec::new(), Vec::new()) };
    let (run, air, js) = (fd.run_speed(&ch), fd.air_speed(&ch), fd.jumpsquat(&ch));
    let window = (dfr - af) as i64;
    let mut still = Vec::new();
    let mut moving = Vec::new();
    for mv in FOLLOW_UPS {
        let Some(md) = fd.move_data(&ch, mv) else { continue };
        let aerial = is_aerial(mv);
        if !aerial && !m0.grounded {
            continue;
        }
        let cost = md.startup + if aerial && m0.grounded { js } else { 0 };
        let mut fit_still = false;
        let mut fit_moving = false;
        for wait in 0..=(window - cost).max(-1) {
            let j = af + (wait + cost - 1) as usize;
            if j >= dfr {
                break;
            }
            let Some(x) = fc(t, j, d) else { break };
            let base_y = if aerial && m0.grounded { m0.y + HOP_RISE } else { m0.y };
            let dy = x.y - base_y;
            if dy < md.reach_y0 - Y_SLACK || dy > md.reach_y1 + Y_SLACK {
                continue;
            }
            let dx = (x.x - m0.x).abs();
            if wait == 0 && dx <= md.reach_x {
                fit_still = true;
            }
            // moving toward them: drift for the whole time if airborne or
            // hopping, else dash while waiting
            let travel = if aerial {
                air * (wait + cost) as f64
            } else if mv.starts_with("Dash") {
                run * wait as f64
            } else {
                0.0
            };
            if dx - travel <= md.reach_x {
                fit_moving = true;
            }
        }
        if fit_still {
            still.push((cost, mv.to_string()));
        }
        if fit_moving {
            moving.push((cost, mv.to_string()));
        }
    }
    still.sort();
    moving.sort();
    (still.into_iter().map(|x| x.1).collect(), moving.into_iter().map(|x| x.1).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replay_decode::timeline::{Fighter, Frame};

    fn cf(state: i64, st: i64, anim: &str, x: f64) -> CharFrame {
        CharFrame {
            x,
            y: 0.0,
            vx: 0.0,
            vy: 0.0,
            kbx: 0.0,
            kby: 0.0,
            damage: 0,
            stocks: Some(3),
            state,
            state_timer: st,
            anim: anim.into(),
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

    fn tl(frames: Vec<(CharFrame, CharFrame)>) -> Timeline {
        Timeline {
            protocol: String::new(),
            stage: "Stage_Test_C".into(),
            tick_rate: 60,
            fighters: vec![
                Fighter { slot: 0, character: "fleet".into(), tag: None, online_name: None },
                Fighter { slot: 1, character: "zetterburn".into(), tag: None, online_name: None },
            ],
            frames: frames
                .into_iter()
                .enumerate()
                .map(|(k, (a, b))| Frame { ms: k as f64 * 16.67, gameplay_frame: k as i64, chars: vec![Some(a), Some(b)] })
                .collect(),
            effects: Vec::new(),
            attack_names: Vec::new(),
            broken_chunks: 0,
        }
    }

    /// An aerial lands on shield: hitlag 3 frames, shieldstun 4 more,
    /// landing lag 9. The defender is free 5 frames before the attacker.
    fn nair_on_shield() -> Timeline {
        let mut f = Vec::new();
        for st in 0..3 {
            let mut a = cf(ST_ATTACK, st, "AN_Fle_NAir", 0.0);
            a.grounded = false;
            f.push((a, cf(ST_SHIELD, 10 + st, "AN_Zet_Shield", 80.0)));
        }
        for hp in (1..=3).rev() {
            let mut a = cf(ST_ATTACK, 3, "AN_Fle_NAir", 0.0);
            a.grounded = false;
            a.hitpause = hp;
            let mut d = cf(ST_SHIELD_STUN, 0, "AN_Zet_Shield", 80.0);
            d.hitpause = hp;
            f.push((a, d));
        }
        for st in 0..9 {
            let d = if st < 4 { cf(ST_SHIELD_STUN, st + 1, "AN_Zet_Shield_Stun", 80.0) } else { cf(ST_SHIELD, st - 4, "AN_Zet_Shield", 80.0) };
            f.push((cf(ST_LANDING_LAG, st, "AN_Fle_Landing_Lag_NAir", 0.0), d));
        }
        for st in 0..20 {
            f.push((cf(ST_IDLE, st, "AN_Fle_Idle", 0.0), cf(ST_SHIELD, 5 + st, "AN_Zet_Shield", 80.0)));
        }
        tl(f)
    }

    #[test]
    fn shield_advantage_from_states() {
        let t = nair_on_shield();
        let fd = FrameData::default();
        let s = shield_hits(&t, &fd);
        assert_eq!(s.len(), 1);
        let s = &s[0];
        assert_eq!((s.attacker, s.defender, s.mv.as_str(), s.hits), (0, 1, "NAir", 1));
        assert_eq!(s.defender_free, 10);
        assert_eq!(s.attacker_free, 15);
        assert_eq!(s.advantage, -5);
        assert!(s.landed);
        assert_eq!(s.air_frames, Some(0));
        assert_eq!(s.defender_next, "held shield");
    }

    #[test]
    fn oos_punish_needs_speed_and_reach() {
        let t = nair_on_shield();
        let mut fd = FrameData::default();
        // a grab that comes out on frame 5 and reaches 100 cm
        for _ in 0..10 {
            *fd.first_hit.entry(("zetterburn".into(), "Grab".into())).or_default().entry(4).or_default() += 1;
            fd.reach.entry(("zetterburn".into(), "Grab".into())).or_default().push((4, 100.0, 0.0));
        }
        assert_eq!(fd.startup("zetterburn", "Grab"), Some(5));
        assert_eq!(shield_hits(&t, &fd)[0].punishes, vec!["grab".to_string()]);
        // out of reach at 80 cm if the grab only reaches 60
        for v in fd.reach.values_mut() {
            v.iter_mut().for_each(|p| p.1 = 60.0);
        }
        assert!(shield_hits(&t, &fd)[0].punishes.is_empty());
    }

    #[test]
    fn startup_ignores_stray_early_hits() {
        let mut fd = FrameData::default();
        let e = fd.first_hit.entry(("fleet".into(), "NAir".into())).or_default();
        e.insert(1, 1);
        e.insert(3, 50);
        e.insert(5, 10);
        assert_eq!(fd.startup("fleet", "NAir"), Some(4));
        assert_eq!(fd.last_active("fleet", "NAir"), Some(5));
    }

    #[test]
    fn a_late_hitbox_covers_the_shield_drop() {
        let t = nair_on_shield();
        let mut fd = FrameData::default();
        for _ in 0..10 {
            *fd.first_hit.entry(("zetterburn".into(), "Grab".into())).or_default().entry(4).or_default() += 1;
            fd.reach.entry(("zetterburn".into(), "Grab".into())).or_default().push((4, 100.0, 0.0));
        }
        // N-air hits on frame 4 and again on frame 12: when he leaves
        // shieldstun the late hitbox is still to come
        let e = fd.first_hit.entry(("fleet".into(), "NAir".into())).or_default();
        e.insert(3, 10);
        e.insert(11, 10);
        let s = shield_hits(&t, &fd);
        assert!(s[0].lingering == 0, "the N-air already landed: nothing lingers");
        assert_eq!(s[0].punishes, vec!["grab".to_string()]);
    }

    #[test]
    fn learns_jumpsquat_and_first_hit() {
        let mut f = Vec::new();
        for st in 0..4 {
            f.push((cf(ST_JUMPSQUAT, st, "AN_Fle_JumpSquat", 0.0), cf(ST_IDLE, st, "AN_Zet_Idle", 80.0)));
        }
        f.push((cf(18, 0, "AN_Fle_Jump", 0.0), cf(ST_IDLE, 4, "AN_Zet_Idle", 80.0)));
        let mut a = cf(ST_ATTACK, 3, "AN_Fle_NAir", 0.0);
        a.hitpause = 5;
        let mut d = cf(31, 0, "AN_Zet_Hurt", 80.0);
        d.hitpause = 5;
        d.last_hit_by = 0;
        f.push((a, d));
        let mut fd = FrameData::default();
        fd.learn(&tl(f));
        assert_eq!(fd.jumpsquat("fleet"), 4);
        assert_eq!(fd.first_hit[&("fleet".to_string(), "NAir".to_string())][&3], 1);
        assert_eq!(fd.reach[&("fleet".to_string(), "NAir".to_string())][0], (3, 80.0, 0.0));
    }
}
