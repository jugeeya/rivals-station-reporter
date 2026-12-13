//! Whole-game decoding: walks every chunk of a replay (not just the last, as
//! [`super::decode_result`] does) and turns the characters' per-frame state
//! into a [`Timeline`]: positions, percent, stocks, action state, animation,
//! inputs, and the hits and deaths derived from them.
//!
//! What the replay carries, per character per frame (schema names): the
//! simulated position, `Velocity`, `KnockbackVelocity`, `State` (0-99, the
//! engine's action state), `FrameStartAnimation` (the animation playing,
//! e.g. `Fleet_FAir`, which is how moves are named), `Window`/`WindowTimer`
//! (the move's phase), `bGrounded`, `FacingDirection`, `HitData.Damage`
//! (percent), `HitData.HitstunDuration`, `HitData.LastHitboxData` (who last
//! hit them and for how much), `HitpauseRemaining`, `HitpauseJoystickAngle`
//! (the stick angle held during hitpause, i.e. DI), `InputHistory` (buttons
//! held and the last stick positions), `ShieldHP`, intangibility and
//! invulnerability frames, and `PlayerMatchStats` on the player entity.
//!
//! Every chunk starts from a full snapshot, so each chunk gets a fresh
//! [`Walker`] and entity state; chunks are 10 s and the game records every
//! tick (60 Hz).

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use serde::Serialize;
use serde_json::{json, Value as Json};

use super::{
    cround, default_reader, fail, parse_container, wrap_add, Build, BuildStore, Container, Dec, DecodeError, Slot, Walker, K, MOD, R, V,
};

// ------------------------------------------------------------------ raw walk

/// Calls `f(chunk, ms, slot, states)` after every decoded record, with the
/// merged state of every kept entity (entity index -> (type, value)).
/// Returns how many chunks stopped early on a record we couldn't follow.
fn walk_records(
    rpl: &Container,
    b: &Build,
    keep: &[bool],
    mut f: impl FnMut(usize, f64, &Slot, &HashMap<usize, (usize, V)>),
) -> R<usize> {
    let mut defaults: HashMap<usize, V> = HashMap::new();
    let mut broken = 0;
    for (ci, chunk) in rpl.chunks.iter().enumerate() {
        let mut walker = Walker::new(b, keep.to_vec());
        let mut states: HashMap<usize, (usize, V)> = HashMap::new();
        let mut br = super::BitReader::new(rpl.data, chunk.payload_bit, chunk.end_bit);
        let turn0 = cround(b.tick_rate as f64 * chunk.t0_ms as f64 / 1000.0).rem_euclid(MOD);
        let mut slot: Option<Slot> = None;
        let mut n = 0usize;
        while br.remaining() >= 8 {
            let t = slot.as_ref().map(|s| wrap_add(s.turn, b.ticks_per_send)).unwrap_or(turn0);
            let next = match walker.record(&mut br, t, slot.as_ref()) {
                Ok(s) => s,
                Err(_) => {
                    broken += 1;
                    break;
                }
            };
            for (idx, ent) in &next.entities {
                if !keep[ent.ty] {
                    continue;
                }
                let start = match states.get(idx) {
                    Some((ty, v)) if ent.had_base && *ty == ent.ty => v.clone(),
                    _ => {
                        if !defaults.contains_key(&ent.ty) {
                            let node = &b.entity_types[ent.ty];
                            let v = match default_reader(node)? {
                                Some(mut r) => Dec { pools: &[] }.flat(node, 1, &mut r, None, true)?,
                                None => V::O(Vec::new()),
                            };
                            defaults.insert(ent.ty, v);
                        }
                        defaults[&ent.ty].clone()
                    }
                };
                states.insert(*idx, (ent.ty, super::merge(Some(&start), &ent.values)));
            }
            states.retain(|idx, _| next.entities.contains_key(idx));
            let ms = chunk.t0_ms as f64 + n as f64 * 1000.0 / b.tick_rate as f64 * b.ticks_per_send as f64;
            f(ci, ms, &next, &states);
            n += 1;
            slot = Some(next);
        }
    }
    Ok(broken)
}

/// A decoded value as JSON, for dumps and exploration.
fn to_json(v: &V) -> Json {
    match v {
        V::Null => Json::Null,
        V::I(i) => json!(i),
        V::F(f) => json!(f),
        V::S(s) => json!(s),
        V::A(a) => Json::Array(a.iter().map(to_json).collect()),
        V::O(o) => Json::Object(o.iter().map(|(k, v)| (k.to_string(), to_json(v))).collect()),
    }
}

/// Which entity types are fighters (see `decode_result`'s `is_char`).
fn char_types(b: &Build) -> Vec<bool> {
    let names = &b.entity_names;
    b.entity_types
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let nm = names[i].as_str();
            n.kind == K::Actor
                && n.mode & 0xFD != 0
                && n.transforms
                    .as_ref()
                    .and_then(|t| t.pos_b.as_ref())
                    .is_some_and(|p| &*p.name == "_SimulatedOrSpectatedPosition")
                && !n.has_field("ArticleData")
                && !matches!(
                    nm,
                    "rivalsgamestateentity" | "rivalsplayerentity" | "rivalsvfxentity" | "rivalsplatformentity"
                )
        })
        .collect()
}

/// Exploration aid: every kept entity of the named types as JSON, for frames
/// whose record index falls in `records` (counted across the whole game).
pub fn dump_entities(store: &BuildStore, path: &Path, types: &[&str], records: std::ops::Range<usize>) -> R<Vec<Json>> {
    let data = std::fs::read(path).or_else(|e| fail(format!("read {}: {e}", path.display())))?;
    let rpl = parse_container(&data)?;
    let b = store.get(&rpl.header.protocol)?;
    let keep: Vec<bool> = b.entity_names.iter().map(|n| types.contains(&n.as_str())).collect();
    let mut out = Vec::new();
    let mut i = 0usize;
    walk_records(&rpl, &b, &keep, |ci, ms, slot, states| {
        if records.contains(&i) {
            let mut ents = serde_json::Map::new();
            for (idx, (ty, v)) in states.iter().collect::<BTreeMap<_, _>>() {
                let u16 = slot.entities.get(idx).map(|e| e.u16).unwrap_or(-1);
                ents.insert(format!("{idx}:{}:slot{u16}", b.entity_names[*ty]), to_json(v));
            }
            out.push(json!({"record": i, "chunk": ci, "ms": ms, "entities": ents}));
        }
        i += 1;
    })?;
    Ok(out)
}

// ------------------------------------------------------------------ timeline

/// One fighter on one frame.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CharFrame {
    pub x: f64,
    pub y: f64,
    pub vx: f64,
    pub vy: f64,
    pub kbx: f64,
    pub kby: f64,
    pub damage: i64,
    pub stocks: Option<i64>,
    pub state: i64,
    pub state_timer: i64,
    pub anim: String,
    pub window: i64,
    pub window_timer: i64,
    pub grounded: bool,
    pub facing: i64,
    pub hitstun: i64,
    pub hitpause: i64,
    /// Stick angle held during hitpause (DI), -1 = neutral.
    pub di_angle: i64,
    /// Player index of whoever last hit this fighter.
    pub last_hit_by: i64,
    pub last_hit_damage: i64,
    pub last_hit_attack: i64,
    pub shield_hp: f64,
    pub intangible: i64,
    pub invulnerable: i64,
    pub inputs_down: i64,
    /// Latest left-stick position, -1..1 each axis.
    pub stick: (f64, f64),
    /// Landing lag of the current landing, frames.
    pub landing_lag: i64,
    /// This fighter's entity index, and the entity whose hitbox last hit it
    /// (someone else's fighter index = a direct hit, anything else = a
    /// projectile or other article).
    pub entity: i64,
    pub last_hit_host: i64,
    /// `HitData.DuplicateAttackCount`: repeats of the same attack, which
    /// raise the DI limit (Sandbert's Space `maxDI`).
    pub dup_attack: i64,
}

/// A visual effect the game spawned: Sandbert's Space reads fast falls,
/// crouch cancels, SDI and kill sparks from these (`rivalsvfxentity`).
#[derive(Debug, Clone, Serialize)]
pub struct Effect {
    /// Frame index it first appeared on.
    pub frame: usize,
    /// `VfxName`, e.g. `"Fastfall"`, `"Crouch Cancel"`, `"SSDI"`,
    /// `"Strong Hit Effect"` (kill spark), `"Critical Hit Effect"`.
    pub name: String,
    /// The entity it's attached to (a fighter's `entity`).
    pub host: i64,
    pub xy: Option<(f64, f64)>,
}

/// The whole game, every frame of every fighter.
#[derive(Debug, Clone, Serialize)]
pub struct Timeline {
    pub protocol: String,
    pub stage: String,
    pub tick_rate: i64,
    /// Fighters by slot: (slot, character, tag).
    pub fighters: Vec<Fighter>,
    pub frames: Vec<Frame>,
    /// Effects, in order of appearance.
    pub effects: Vec<Effect>,
    /// `ERivalsCharacterAttack` names by value (`HitData.Attack`), when the
    /// build carries the enum.
    pub attack_names: Vec<String>,
    /// Chunks that stopped early on a record the decoder couldn't follow.
    pub broken_chunks: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Fighter {
    pub slot: i64,
    pub character: String,
    pub tag: Option<String>,
    pub online_name: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Frame {
    /// Milliseconds since the replay started (what the replay player's
    /// scrub bar counts).
    pub ms: f64,
    /// The game's own `GameplayFrame` (-1 before the match starts).
    pub gameplay_frame: i64,
    /// Per slot; `None` when the fighter wasn't on the field.
    pub chars: Vec<Option<CharFrame>>,
}

fn f(v: Option<&V>) -> f64 {
    match v {
        Some(V::F(x)) => *x,
        Some(V::I(i)) => *i as f64,
        _ => 0.0,
    }
}
fn i(v: Option<&V>) -> i64 {
    v.and_then(V::int).unwrap_or(0)
}
fn vec2(v: Option<&V>) -> (f64, f64) {
    match v {
        Some(V::A(a)) if a.len() >= 2 => (f(a.first()), f(a.get(1))),
        _ => (0.0, 0.0),
    }
}

fn char_frame(v: &V, stocks: Option<i64>, entity: i64) -> CharFrame {
    let pos = v.get("_SimulatedOrSpectatedPosition");
    // Positions are 3D in UE space: X across the stage, Z up.
    let (x, y) = match pos {
        Some(V::A(a)) if a.len() >= 3 => (f(a.first()), f(a.get(2))),
        Some(V::A(a)) if a.len() == 2 => (f(a.first()), f(a.get(1))),
        _ => (0.0, 0.0),
    };
    let (vx, vy) = vec2(v.get("Velocity"));
    let (kbx, kby) = vec2(v.get("KnockbackVelocity"));
    let hd = v.get("HitData");
    let lh = hd.and_then(|h| h.get("LastHitboxData"));
    let ih = v.get("InputHistory");
    let stick = ih
        .map(|h| {
            let li = i(h.get("LatestJoystickIndex")) as usize;
            vec2(h.get("JoystickHistory").and_then(|a| a.arr().get(li)))
        })
        .unwrap_or((0.0, 0.0));
    CharFrame {
        x,
        y,
        vx,
        vy,
        kbx,
        kby,
        damage: i(hd.and_then(|h| h.get("Damage"))),
        stocks,
        state: i(v.get("State")),
        state_timer: i(v.get("StateTimer")),
        anim: v.get("FrameStartAnimation").and_then(V::str).unwrap_or("").to_string(),
        window: i(v.get("Window")),
        window_timer: i(v.get("WindowTimer")),
        grounded: i(v.get("bGrounded")) != 0,
        facing: i(v.get("FacingDirection")),
        hitstun: i(hd.and_then(|h| h.get("HitstunDuration"))),
        hitpause: i(v.get("HitpauseRemaining")),
        di_angle: v.get("HitpauseJoystickAngle").and_then(V::int).unwrap_or(-1),
        last_hit_by: lh.and_then(|l| l.get("LastHitboxPlayerIndex")).and_then(V::int).unwrap_or(-1),
        last_hit_damage: i(lh.and_then(|l| l.get("LastHitboxDamage"))),
        last_hit_attack: i(hd.and_then(|h| h.get("Attack"))),
        shield_hp: f(v.get("ShieldHP")),
        intangible: i(v.get("IntangibilityFrames")),
        invulnerable: i(v.get("InvulnerabilityFrames")),
        inputs_down: i(ih.and_then(|h| h.get("InputsDown"))),
        stick,
        landing_lag: i(v.get("MovementData").and_then(|m| m.get("LandingLagDuration"))),
        entity,
        last_hit_host: lh.and_then(|l| l.get("LastHitboxHostEntityIndex")).and_then(V::int).unwrap_or(-1),
        dup_attack: i(hd.and_then(|h| h.get("DuplicateAttackCount"))).max(0),
    }
}

impl BuildStore {
    /// Decode every frame of `path`. See the module docs.
    pub fn timeline_file(&self, path: &Path) -> R<Timeline> {
        let data = std::fs::read(path).or_else(|e| fail(format!("read {}: {e}", path.display())))?;
        self.timeline(&data)
    }

    pub fn timeline(&self, data: &[u8]) -> R<Timeline> {
        let rpl = parse_container(data)?;
        let b = self.get(&rpl.header.protocol)?;
        build_timeline(&rpl, &b)
    }
}

fn build_timeline(rpl: &Container, b: &Build) -> R<Timeline> {
    let names = &b.entity_names;
    let is_char = char_types(b);
    let gs_ty = names.iter().position(|n| n == "rivalsgamestateentity");
    let pl_ty = names.iter().position(|n| n == "rivalsplayerentity");
    let fx_ty = names.iter().position(|n| n == "rivalsvfxentity");
    let keep: Vec<bool> = (0..names.len())
        .map(|t| is_char[t] || Some(t) == gs_ty || Some(t) == pl_ty || Some(t) == fx_ty)
        .collect();
    let mut effects: Vec<Effect> = Vec::new();
    let mut live_fx: HashMap<usize, String> = HashMap::new();
    let max_slots = b.max_players;
    let mut frames = Vec::new();
    let mut chars: BTreeMap<i64, String> = BTreeMap::new();
    let mut tags: HashMap<i64, String> = HashMap::new();
    let mut onames: HashMap<i64, String> = HashMap::new();
    let mut stage = String::new();
    let broken = walk_records(rpl, b, &keep, |_ci, ms, slot, states| {
        let mut gameplay_frame = -1;
        let mut stocks: HashMap<i64, i64> = HashMap::new();
        for (idx, (ty, v)) in states {
            let u16 = slot.entities.get(idx).map(|e| e.u16).unwrap_or(-1);
            if Some(*ty) == gs_ty {
                gameplay_frame = v
                    .get("GameplaySession")
                    .and_then(|s| s.get("GameplayFrame"))
                    .and_then(V::int)
                    .unwrap_or(-1);
                if stage.is_empty() {
                    if let Some(s) = v.get("CurrentStageData").and_then(V::str) {
                        stage = s.rsplit(['.', '/']).next().unwrap_or(s).to_string();
                    }
                }
            } else if Some(*ty) == fx_ty {
                // a new effect: an entity index we haven't seen showing this name
                let name = v.get("VfxName").and_then(V::str).unwrap_or("");
                if !name.is_empty() && live_fx.get(idx).map(String::as_str) != Some(name) {
                    let pos = if u16 >= 0 { v.get("_SimulatedOrSpectatedPosition") } else { v.get("_NeitherSimulatedNorSpectatedPosition") };
                    let xy = match pos {
                        Some(V::A(a)) if a.len() == 3 => Some((f(a.first()), f(a.get(2)))),
                        _ => None,
                    };
                    effects.push(Effect {
                        frame: frames.len(),
                        name: name.to_string(),
                        host: v.get("HostEntityIndex").and_then(V::int).unwrap_or(-1),
                        xy,
                    });
                    live_fx.insert(*idx, name.to_string());
                }
            } else if Some(*ty) == pl_ty && u16 >= 0 {
                if let Some(s) = v.get("StocksRemaining").and_then(V::int) {
                    stocks.insert(u16, s);
                }
                if let Some(t) = v.get("PlayerTagName").and_then(V::str).filter(|t| !t.is_empty()) {
                    tags.entry(u16).or_insert_with(|| t.to_string());
                }
                if let Some(t) = v.get("DisplayName").and_then(V::str).filter(|t| !t.is_empty()) {
                    onames.entry(u16).or_insert_with(|| t.to_string());
                }
            }
        }
        let mut cs: Vec<Option<CharFrame>> = vec![None; max_slots];
        // lowest entity index per slot is the fighter (others are clones etc.)
        for (idx, (ty, v)) in states.iter().collect::<BTreeMap<_, _>>() {
            if !is_char[*ty] {
                continue;
            }
            let u16 = slot.entities.get(idx).map(|e| e.u16).unwrap_or(-1);
            if u16 < 0 || u16 as usize >= max_slots || cs[u16 as usize].is_some() {
                continue;
            }
            chars.entry(u16).or_insert_with(|| names[*ty].clone());
            cs[u16 as usize] = Some(char_frame(v, stocks.get(&u16).copied(), *idx as i64));
        }
        live_fx.retain(|idx, _| states.get(idx).is_some_and(|(ty, _)| Some(*ty) == fx_ty));
        frames.push(Frame { ms, gameplay_frame, chars: cs });
    })?;
    if frames.is_empty() {
        return Err(DecodeError::Fail("no records".into()));
    }
    let fighters = chars
        .into_iter()
        .map(|(slot, character)| Fighter {
            slot,
            character,
            tag: tags.get(&slot).cloned(),
            online_name: onames.get(&slot).cloned(),
        })
        .collect();
    Ok(Timeline {
        protocol: b.protocol.clone(),
        stage,
        tick_rate: b.tick_rate,
        fighters,
        frames,
        effects,
        attack_names: b.enums.get("ERivalsCharacterAttack").cloned().unwrap_or_default(),
        broken_chunks: broken,
    })
}
