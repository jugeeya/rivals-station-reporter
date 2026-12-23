//! Reads a game's result out of a Rivals 2 `.rpl` replay: each side's
//! in-game tag, character, finishing rank, and the set state the game itself
//! keeps (best-of setting, set wins, every game's result so far).
//!
//! A Rust port of the decoding core of sillypears' Sandbert's Space replay
//! viewer (`rivals-replay.js`, <https://github.com/sillypears/Sandbert-s-Basement>,
//! used here with the author's permission). The replay is a SnapNet
//! recording: per-chunk bitstreams of entity snapshots, each entity
//! delta-encoded against its state in the previous record. How each field is
//! encoded comes from a per-game-build schema that sillypears generates from
//! the game's executable (`builds/<protocol>.js` on the site); the schemas we
//! know are bundled in `replay_builds/`, and newer ones are fetched from the
//! site and cached (see [`BuildStore`]).
//!
//! Only the last chunk is decoded. Every chunk starts from a full snapshot
//! (its first record has no baseline), and the last ~10 seconds of a replay
//! already hold the end-of-game state, so this is ~100x cheaper than
//! decoding the whole file and gives the same result.
//!
//! The port follows the JS function for function, so the two can be checked
//! side by side; names in comments refer to it.

pub mod timeline;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::Deserialize;
use serde_json::Value as Json;

// ------------------------------------------------------------------ errors

#[derive(Debug, Clone, PartialEq)]
pub enum DecodeError {
    /// Not a replay, truncated, or a bitstream this schema can't follow.
    Fail(String),
    /// Recorded on a game build we have no schema for.
    Unsupported(String),
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DecodeError::Fail(m) => write!(f, "{m}"),
            DecodeError::Unsupported(p) => write!(f, "unsupported game build (protocol {p})"),
        }
    }
}

type R<T> = Result<T, DecodeError>;

fn fail<T>(m: impl Into<String>) -> R<T> {
    Err(DecodeError::Fail(m.into()))
}

// ------------------------------------------------------------------ result

/// One side of the game, as the game itself recorded it.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct DecodedPlayer {
    pub slot: i64,
    /// Lowercase entity name, e.g. `"fleet"`, `"burnette"`.
    pub character: Option<String>,
    /// The in-game tag (`PlayerTagName`), set for local and online players.
    pub tag: Option<String>,
    /// The online account name (`DisplayName`); empty for local players.
    pub online_name: Option<String>,
    /// Finishing place: 0 = won.
    pub rank: Option<i64>,
    /// This game's `bMatchVictory`, when the game ended inside the decoded chunk.
    pub won: Option<bool>,
    pub stocks: Option<i64>,
    /// Set wins after this game (`Wins`).
    pub set_wins: Option<i64>,
    /// Every game of the set so far, this one last (`MatchHistory`).
    pub set_history: Vec<bool>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct DecodedReplay {
    pub protocol: String,
    pub game_version: Option<String>,
    /// EReplayMatchType: 1 local, 2 online, 3 ranked.
    pub match_type: u8,
    /// The match-end frame was reached (not quit or cut off).
    pub finished: bool,
    pub tourney: Option<bool>,
    /// Set wins needed to take the set (2 = Bo3, 3 = Bo5) when tourney mode is on.
    pub wins_required: Option<i64>,
    pub players: Vec<DecodedPlayer>,
}

impl DecodedReplay {
    /// The single player who finished first, if exactly one did.
    pub fn winner(&self) -> Option<&DecodedPlayer> {
        let mut w = self.players.iter().filter(|p| p.rank == Some(0));
        match (w.next(), w.next()) {
            (Some(p), None) => Some(p),
            _ => None,
        }
    }

    /// "bo3" / "bo5" when the game was played as part of a tourney-mode set.
    pub fn format(&self) -> Option<String> {
        match (self.tourney, self.wins_required) {
            (Some(true), Some(w)) if w > 0 => Some(format!("bo{}", 2 * w - 1)),
            _ => None,
        }
    }

    /// The player who has now won the set, per the game's own count.
    pub fn set_winner(&self) -> Option<&DecodedPlayer> {
        if self.tourney != Some(true) {
            return None;
        }
        let need = self.wins_required.filter(|w| *w > 0)?;
        let mut w = self
            .players
            .iter()
            .filter(|p| p.set_wins.is_some_and(|s| s >= need));
        match (w.next(), w.next()) {
            (Some(p), None) => Some(p),
            _ => None,
        }
    }
}

// ------------------------------------------------------------------ schema

#[derive(Deserialize)]
struct RawBuild {
    protocol: String,
    #[serde(default)]
    version: Option<String>,
    /// Game enums read from the executable by Sandbert's Space
    /// (`ERivalsCharacterState`, `ERivalsCharacterAttack`, ...).
    #[serde(default)]
    enums: HashMap<String, Vec<Option<String>>>,
    profile: RawProfile,
    schema: RawSchema,
}

#[derive(Deserialize)]
struct RawProfile {
    config: RawConfig,
    entity_types: Vec<RawNamed>,
    event_types: Vec<RawNamed>,
    string_pools: Vec<Json>,
    scenes: Vec<Json>,
    pool_widths: HashMap<String, u32>,
    default_pool_width: u32,
    record_flags: u32,
    f0_max: i64,
    event_turn_flags: HashMap<String, Json>,
    #[serde(default)]
    version: Option<String>,
}

#[derive(Deserialize)]
struct RawConfig {
    tick_rate: i64,
    max_entities: i64,
    max_events: i64,
    max_players: i64,
    lagcomp_ms: f64,
    ticks_per_server_send: i64,
}

#[derive(Deserialize)]
struct RawNamed {
    name: String,
}

#[derive(Deserialize)]
struct RawSchema {
    entity_types: Vec<RawNode>,
    event_types: Vec<Option<RawNode>>,
}

#[derive(Deserialize)]
struct RawChild {
    dim: usize,
    node: RawNode,
}

#[derive(Deserialize)]
struct RawDefault {
    #[serde(default)]
    nbits: usize,
    #[serde(default)]
    hex: Option<String>,
    #[serde(default)]
    missing: bool,
}

#[derive(Deserialize)]
struct RawTransforms {
    pos_a: Option<Box<RawNode>>,
    pos_b: Option<Box<RawNode>>,
    rot_a: Option<Box<RawNode>>,
    rot_b: Option<Box<RawNode>>,
    angvel: Option<Box<RawNode>>,
    vel: Option<Box<RawNode>>,
}

#[derive(Deserialize)]
struct RawNode {
    kind: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    cond: u8,
    #[serde(default)]
    interp: bool,
    #[serde(default)]
    min: Json,
    #[serde(default)]
    max: Json,
    #[serde(default)]
    step: Json,
    #[serde(default)]
    mode: i64,
    #[serde(default)]
    exp: u32,
    #[serde(default)]
    man: u32,
    #[serde(default)]
    quant: Vec<i64>,
    #[serde(default)]
    qmax: Vec<u64>,
    #[serde(default)]
    dmax: Vec<u64>,
    #[serde(default)]
    pool: i64,
    #[serde(default)]
    capacity: i64,
    #[serde(default)]
    poolable: bool,
    #[serde(default)]
    bits: u32,
    #[serde(default)]
    leaves: Vec<RawChild>,
    #[serde(default)]
    nested: Vec<RawChild>,
    #[serde(default)]
    arrays: Vec<RawChild>,
    #[serde(default)]
    default: Option<RawDefault>,
    #[serde(default)]
    transforms: Option<RawTransforms>,
    #[serde(default)]
    components: Vec<RawNode>,
    #[serde(default)]
    elem: Option<Box<RawNode>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum K {
    Actor,
    Object,
    Array,
    Bool,
    Int32,
    EntityIndex,
    Float,
    Double,
    Vector2,
    Vector3,
    Vector3d,
    Rotator,
    VariableFloat,
    Str,
    Quat,
    /// A field the schema generator couldn't resolve; fails only if read.
    Missing,
}

struct Child {
    dim: usize,
    node: Node,
}

/// Each present only when the actor's transform mode uses it.
struct Transforms {
    pos_a: Option<Node>,
    pos_b: Option<Node>,
    rot_a: Option<Node>,
    rot_b: Option<Node>,
    /// only for physics actors (mode 4)
    angvel: Option<Node>,
    vel: Option<Node>,
}

enum DefaultState {
    None,
    Missing,
    Bits(Vec<u8>, usize),
}

struct Node {
    kind: K,
    name: Arc<str>,
    cond: u8,
    interp: bool,
    // scalar int / float ranges
    imin: i64,
    imax: i64,
    fmin: f64,
    fmax: f64,
    fstep: f64,
    mode: i64,
    exp: u32,
    man: u32,
    // vectors
    quant: Vec<bool>,
    qmax: Vec<u64>,
    dmax: Vec<u64>,
    vstep: Vec<f64>,
    vmin: Vec<f64>,
    // strings
    pool: i64,
    capacity: i64,
    poolable: bool,
    bits: u32,
    /// leaves, nested, arrays in that order (GROUPS)
    children: Vec<Child>,
    default: DefaultState,
    transforms: Option<Box<Transforms>>,
    components: Vec<Node>,
    elem: Option<Box<Node>>,
}

fn num(v: &Json) -> f64 {
    v.as_f64().unwrap_or(0.0)
}

fn nums(v: &Json) -> Vec<f64> {
    v.as_array()
        .map(|a| a.iter().map(num).collect())
        .unwrap_or_default()
}

fn hex_bytes(h: &str) -> R<Vec<u8>> {
    (0..h.len() / 2)
        .map(|i| u8::from_str_radix(&h[2 * i..2 * i + 2], 16).or_else(|_| fail("bad default hex")))
        .collect()
}

impl Node {
    fn from_raw(r: RawNode) -> R<Node> {
        let name = r.name.clone().unwrap_or_default();
        let kind = match r.kind.as_str() {
            "actor" => K::Actor,
            "object" => K::Object,
            "array" => K::Array,
            "bool" => K::Bool,
            "int32" => K::Int32,
            "entity_index" => K::EntityIndex,
            "float" => K::Float,
            "double" => K::Double,
            "vector2" => K::Vector2,
            "vector3" => K::Vector3,
            "vector3d" => K::Vector3d,
            "rotator" => K::Rotator,
            "variable_float" => K::VariableFloat,
            "string" => K::Str,
            "quat" => K::Quat,
            "missing" => K::Missing,
            other => return fail(format!("no reader for serializer kind {other} ({name})")),
        };
        let vector = matches!(kind, K::Vector2 | K::Vector3 | K::Vector3d);
        let mut children = Vec::new();
        for c in r.leaves.into_iter().chain(r.nested).chain(r.arrays) {
            children.push(Child { dim: c.dim, node: Node::from_raw(c.node)? });
        }
        let default = match r.default {
            None => DefaultState::None,
            Some(d) if d.missing => DefaultState::Missing,
            Some(d) => match d.hex {
                Some(h) => DefaultState::Bits(hex_bytes(&h)?, d.nbits),
                None => DefaultState::None,
            },
        };
        let transforms = match r.transforms {
            Some(t) => Some(Box::new(Transforms {
                pos_a: t.pos_a.map(|n| Node::from_raw(*n)).transpose()?,
                pos_b: t.pos_b.map(|n| Node::from_raw(*n)).transpose()?,
                rot_a: t.rot_a.map(|n| Node::from_raw(*n)).transpose()?,
                rot_b: t.rot_b.map(|n| Node::from_raw(*n)).transpose()?,
                angvel: t.angvel.map(|n| Node::from_raw(*n)).transpose()?,
                vel: t.vel.map(|n| Node::from_raw(*n)).transpose()?,
            })),
            None => None,
        };
        let components = r.components.into_iter().map(Node::from_raw).collect::<R<Vec<_>>>()?;
        let elem = match r.elem {
            Some(e) => Some(Box::new(Node::from_raw(*e)?)),
            None => None,
        };
        Ok(Node {
            kind,
            name: Arc::from(name.as_str()),
            cond: r.cond,
            interp: r.interp,
            imin: num(&r.min) as i64,
            imax: num(&r.max) as i64,
            fmin: if vector { 0.0 } else { num(&r.min) },
            fmax: num(&r.max),
            fstep: if vector { 0.0 } else { num(&r.step) },
            mode: r.mode,
            exp: r.exp,
            man: r.man,
            quant: r.quant.iter().map(|q| *q != 0).collect(),
            qmax: r.qmax,
            dmax: r.dmax,
            vstep: if vector { nums(&r.step) } else { Vec::new() },
            vmin: if vector { nums(&r.min) } else { Vec::new() },
            pool: r.pool,
            capacity: r.capacity,
            poolable: r.poolable,
            bits: r.bits,
            children,
            default,
            transforms,
            components,
            elem,
        })
    }

    fn is_struct(&self) -> bool {
        matches!(self.kind, K::Actor | K::Object)
    }

    fn has_field(&self, name: &str) -> bool {
        self.children.iter().any(|c| &*c.node.name == name)
            || self.components.iter().any(|c| &*c.name == name)
    }
}

/// One game build's protocol profile and field schema.
pub struct Build {
    protocol: String,
    version: Option<String>,
    tick_rate: i64,
    max_entities: i64,
    max_events: i64,
    max_players: usize,
    lagcomp_ms: f64,
    ticks_per_send: i64,
    entity_names: Vec<String>,
    n_event_types: i64,
    n_pools: usize,
    n_scenes: i64,
    pool_widths: HashMap<usize, u32>,
    default_pool_width: u32,
    flags: u32,
    f0_max: i64,
    event_turn_flags: HashMap<i64, bool>,
    entity_types: Vec<Node>,
    event_types: Vec<Option<Node>>,
    /// Enum value names by enum (empty when the schema doesn't carry them).
    pub(crate) enums: HashMap<String, Vec<String>>,
}

impl Build {
    /// Parse a build from its JSON (the argument of the site's
    /// `RR.registerBuild(...)`, or one of our trimmed bundled copies).
    pub fn from_json(text: &str) -> R<Build> {
        let raw: RawBuild =
            serde_json::from_str(text).or_else(|e| fail(format!("build schema: {e}")))?;
        let p = raw.profile;
        let mut etf = HashMap::new();
        for (k, v) in p.event_turn_flags {
            let on = v.as_bool().unwrap_or_else(|| v.as_f64().unwrap_or(0.0) != 0.0);
            etf.insert(k.parse::<i64>().unwrap_or(-1), on);
        }
        let enums = raw
            .enums
            .into_iter()
            .map(|(k, v)| (k, v.into_iter().map(Option::unwrap_or_default).collect()))
            .collect();
        Ok(Build {
            enums,
            protocol: raw.protocol,
            version: raw.version.or(p.version),
            tick_rate: p.config.tick_rate,
            max_entities: p.config.max_entities,
            max_events: p.config.max_events,
            max_players: p.config.max_players as usize,
            lagcomp_ms: p.config.lagcomp_ms,
            ticks_per_send: p.config.ticks_per_server_send,
            entity_names: p.entity_types.into_iter().map(|e| e.name).collect(),
            n_event_types: p.event_types.len() as i64,
            n_pools: p.string_pools.len(),
            n_scenes: p.scenes.len() as i64,
            pool_widths: p
                .pool_widths
                .into_iter()
                .filter_map(|(k, v)| Some((k.parse().ok()?, v)))
                .collect(),
            default_pool_width: p.default_pool_width,
            flags: p.record_flags,
            f0_max: p.f0_max,
            event_turn_flags: etf,
            entity_types: raw
                .schema
                .entity_types
                .into_iter()
                .map(Node::from_raw)
                .collect::<R<_>>()?,
            event_types: raw
                .schema
                .event_types
                .into_iter()
                .map(|n| n.map(Node::from_raw).transpose())
                .collect::<R<_>>()?,
        })
    }

    pub fn protocol(&self) -> &str {
        &self.protocol
    }

    fn pool_width(&self, i: usize) -> u32 {
        self.pool_widths.get(&i).copied().unwrap_or(self.default_pool_width)
    }
}

// ------------------------------------------------------------------ build store

/// Schemas bundled with the app: (protocol, gzipped JSON).
const BUNDLED: &[(&str, &[u8])] = &[
    ("7c87b558091335cf", include_bytes!("../replay_builds/7c87b558091335cf.json.gz")),
    ("8bc95b02f54e097b", include_bytes!("../replay_builds/8bc95b02f54e097b.json.gz")),
    ("bdb958e1674712d5", include_bytes!("../replay_builds/bdb958e1674712d5.json.gz")),
];

/// Game builds whose network schema is identical to an earlier one's: only
/// the protocol id changed. (new protocol, protocol whose schema it uses)
///
/// - `d921e9d40d09668b` is 1.8.2 (build 31645, 12-15-2026), the same schema
///   as 1.8.1: every 1.8.2 replay on hand decodes cleanly with it, damage and
///   winners match the game's own stats save, and the three enums read from
///   the running 1.8.2 game (`ue_explore enum ...`) are unchanged.
const ALIASES: &[(&str, &str)] = &[("d921e9d40d09668b", "bdb958e1674712d5")];

/// Where newer build schemas are published.
const BUILDS_URL: &str = "https://sandberts.space/builds/";

/// Finds the schema for a replay's game build: bundled, then cached on disk,
/// then fetched from Sandbert's Space (once per build per run) and cached.
pub struct BuildStore {
    cache_dir: Option<PathBuf>,
    fetch: bool,
    loaded: Mutex<HashMap<String, Arc<Build>>>,
    tried: Mutex<HashSet<String>>,
}

impl BuildStore {
    pub fn new(cache_dir: Option<PathBuf>, fetch: bool) -> Self {
        Self {
            cache_dir,
            fetch,
            loaded: Mutex::new(HashMap::new()),
            tried: Mutex::new(HashSet::new()),
        }
    }

    fn valid_protocol(p: &str) -> bool {
        p.len() == 16 && p.bytes().all(|b| b.is_ascii_hexdigit())
    }

    pub fn get(&self, protocol: &str) -> R<Arc<Build>> {
        if let Some(b) = self.loaded.lock().unwrap().get(protocol) {
            return Ok(b.clone());
        }
        let unsupported = || DecodeError::Unsupported(protocol.to_string());
        if !Self::valid_protocol(protocol) {
            return Err(unsupported());
        }
        // an alias decodes with its source build's schema
        let source = ALIASES.iter().find(|(p, _)| *p == protocol).map_or(protocol, |(_, s)| *s);
        let text = if let Some((_, gz)) = BUNDLED.iter().find(|(p, _)| *p == source) {
            let mut s = String::new();
            flate2::read::GzDecoder::new(*gz)
                .read_to_string(&mut s)
                .or_else(|e| fail(format!("bundled schema {protocol}: {e}")))?;
            s
        } else if let Some(s) = self.cached(protocol) {
            s
        } else {
            if !self.fetch || !self.tried.lock().unwrap().insert(protocol.to_string()) {
                return Err(unsupported());
            }
            let s = Self::download(protocol).ok_or_else(unsupported)?;
            if let Some(dir) = &self.cache_dir {
                let _ = std::fs::create_dir_all(dir);
                let _ = std::fs::write(dir.join(format!("{protocol}.json")), &s);
            }
            s
        };
        let mut build = Build::from_json(&text)?;
        if build.protocol != source {
            return fail(format!("schema for {source} names {}", build.protocol));
        }
        build.protocol = protocol.to_string();
        let build = Arc::new(build);
        self.loaded
            .lock()
            .unwrap()
            .insert(protocol.to_string(), build.clone());
        Ok(build)
    }

    fn cached(&self, protocol: &str) -> Option<String> {
        std::fs::read_to_string(self.cache_dir.as_ref()?.join(format!("{protocol}.json"))).ok()
    }

    /// `builds/<protocol>.js` is `RR.registerBuild({...});` — keep the JSON.
    fn download(protocol: &str) -> Option<String> {
        let client = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(20))
            .build()
            .ok()?;
        let resp = client
            .get(format!("{BUILDS_URL}{protocol}.js"))
            .send()
            .ok()?
            .error_for_status()
            .ok()?;
        let body = resp.text().ok()?;
        let start = body.find("RR.registerBuild(")? + "RR.registerBuild(".len();
        let end = body.rfind(')')?;
        (end > start).then(|| body[start..end].to_string())
    }

    /// Decode `path`'s result. See the module docs.
    pub fn decode_file(&self, path: &Path) -> R<DecodedReplay> {
        let data = std::fs::read(path).or_else(|e| fail(format!("read {}: {e}", path.display())))?;
        self.decode(&data)
    }

    pub fn decode(&self, data: &[u8]) -> R<DecodedReplay> {
        let rpl = parse_container(data)?;
        let build = self.get(&rpl.header.protocol)?;
        decode_result(&rpl, &build)
    }
}

// ------------------------------------------------------------------ bits

fn bitlen(x: u64) -> u32 {
    64 - x.leading_zeros()
}

fn bitlen_f(x: f64) -> u32 {
    if x <= 0.0 {
        0
    } else {
        bitlen(x as u64)
    }
}

/// MSB-first bit reader over `d[p/8..n/8]`.
#[derive(Clone)]
struct BitReader<'d> {
    d: &'d [u8],
    p: usize,
    n: usize,
}

impl<'d> BitReader<'d> {
    fn new(d: &'d [u8], p: usize, n: usize) -> Self {
        Self { d, p, n }
    }
    fn remaining(&self) -> usize {
        self.n.saturating_sub(self.p)
    }
    fn bit(&mut self) -> R<bool> {
        Ok(self.read(1)? != 0)
    }
    fn int32(&mut self, mn: i64, mx: i64) -> R<i64> {
        r_int32(self, mn, mx)
    }
    fn turn(&mut self) -> R<i64> {
        self.int32(-1, 0xFFF_FFFF)
    }
    fn cstring(&mut self) -> R<Vec<u8>> {
        let mut buf = Vec::new();
        loop {
            let b = self.read(8)? as u8;
            if b == 0 {
                return Ok(buf);
            }
            buf.push(b);
            if buf.len() >= 1024 {
                return fail(format!("string longer than 1024 @{}", self.p));
            }
        }
    }
}

/// Anything bits can be read from: a reader, or a reader teed into a writer.
trait Src {
    fn read(&mut self, n: u32) -> R<u64>;
}

impl Src for BitReader<'_> {
    fn read(&mut self, n: u32) -> R<u64> {
        if n == 0 {
            return Ok(0);
        }
        let n = n as usize;
        if self.p + n > self.n {
            return fail(format!("bit overrun: need {n} bits @{} (end {})", self.p, self.n));
        }
        let mut v: u64 = 0;
        let mut p = self.p;
        let mut rem = n;
        while rem > 0 {
            let bo = p & 7;
            let take = (8 - bo).min(rem);
            let bits = (self.d[p >> 3] as u64 >> (8 - bo - take)) & ((1u64 << take) - 1);
            v = (v << take) | bits;
            p += take;
            rem -= take;
        }
        self.p = p;
        Ok(v)
    }
}

/// The flat encoding of an entity's state: the next record's baseline.
#[derive(Clone, Default)]
struct Bits {
    bytes: Vec<u8>,
    nbits: usize,
}

#[derive(Default)]
struct Writer {
    buf: Vec<u8>,
    n: usize,
}

impl Writer {
    fn put(&mut self, v: u64, w: u32) {
        for i in (0..w).rev() {
            if self.n >> 3 >= self.buf.len() {
                self.buf.push(0);
            }
            if (v >> i) & 1 == 1 {
                self.buf[self.n >> 3] |= 1 << (7 - (self.n & 7));
            }
            self.n += 1;
        }
    }
    fn result(self) -> Bits {
        Bits { bytes: self.buf, nbits: self.n }
    }
}

struct Tee<'a, 'd> {
    r: &'a mut BitReader<'d>,
    w: Option<&'a mut Writer>,
}

impl Src for Tee<'_, '_> {
    fn read(&mut self, n: u32) -> R<u64> {
        let v = self.r.read(n)?;
        if let Some(w) = self.w.as_deref_mut() {
            w.put(v, n);
        }
        Ok(v)
    }
}

const MOD: i64 = 1 << 28;

fn wrap_add(a: i64, b: i64) -> i64 {
    (a + b).rem_euclid(MOD)
}

fn wrap_sub(a: i64, b: i64) -> i64 {
    let v = a - b;
    let half = MOD / 2;
    if v <= -half {
        v + MOD
    } else if v >= half {
        v - MOD
    } else {
        v
    }
}

fn cround(x: f64) -> i64 {
    if x >= 0.0 {
        (x + 0.5).floor() as i64
    } else {
        (x - 0.5).ceil() as i64
    }
}

// ------------------------------------------------------------------ container

/// What a replay's header says about the match itself. Readable without the
/// game build's schema.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplayHeader {
    /// Match length in seconds. The file name's time is when the match ENDED
    /// (checked over 80 consecutive replays), so end - duration is its start.
    pub duration_s: f64,
    /// The stage (its skin's asset name), e.g. `AetherianForest`.
    pub stage: Option<String>,
}

/// Read a replay's header. None when the file isn't a complete replay.
pub fn read_header(data: &[u8]) -> Option<ReplayHeader> {
    let h = parse_container(data).ok()?.header;
    // Both are on the game session's clock, not from the match's own zero.
    let ms = h.end_ms.checked_sub(h.start_ms).filter(|ms| *ms > 0)?;
    let stage = h.stage.rsplit(':').next().unwrap_or_default();
    let stage = stage.strip_prefix("StageSkin_").unwrap_or(stage);
    Some(ReplayHeader {
        duration_s: ms as f64 / 1000.0,
        stage: (!stage.is_empty()).then(|| stage.to_string()),
    })
}

struct Header {
    protocol: String,
    start_ms: u32,
    end_ms: u32,
    stage: String,
    match_type: u8,
    /// (slot, character asset) per header player
    players: Vec<(u8, String)>,
}

struct Chunk {
    t0_ms: u32,
    payload_bit: usize,
    end_bit: usize,
}

struct Container<'d> {
    header: Header,
    chunks: Vec<Chunk>,
    data: &'d [u8],
}

fn parse_container(data: &[u8]) -> R<Container<'_>> {
    let mut p = 0usize;
    macro_rules! need {
        ($n:expr, $w:expr) => {
            if p + $n > data.len() {
                return fail(format!("truncated reading {} @0x{:x}", $w, p));
            }
        };
    }
    let u8_ = |p: &mut usize| -> R<u8> {
        if *p + 1 > data.len() {
            return fail("truncated");
        }
        *p += 1;
        Ok(data[*p - 1])
    };
    let u32_ = |p: &mut usize| -> R<u32> {
        if *p + 4 > data.len() {
            return fail("truncated");
        }
        let v = u32::from_le_bytes(data[*p..*p + 4].try_into().unwrap());
        *p += 4;
        Ok(v)
    };
    let fstring = |p: &mut usize| -> R<String> {
        let n = u32_(p)? as i32;
        if n == 0 {
            return Ok(String::new());
        }
        if n > 0 {
            let n = n as usize;
            if n > 4096 || *p + n > data.len() {
                return fail("string length");
            }
            let s: String = data[*p..*p + n - 1].iter().map(|&b| b as char).collect();
            *p += n;
            return Ok(s);
        }
        let m = (-n) as usize;
        if m > 4096 || *p + 2 * m > data.len() {
            return fail("string length");
        }
        let units: Vec<u16> = (0..m - 1)
            .map(|i| u16::from_le_bytes([data[*p + 2 * i], data[*p + 2 * i + 1]]))
            .collect();
        *p += 2 * m;
        Ok(String::from_utf16_lossy(&units))
    };
    let ftext = |p: &mut usize| -> R<String> {
        let _flags = u32_(p)?;
        let hist = u8_(p)? as i8;
        if hist != -1 {
            return fail(format!("text history type {hist} unsupported"));
        }
        let has = u32_(p)?;
        if has != 0 {
            fstring(p)
        } else {
            Ok(String::new())
        }
    };
    need!(8, "protocol id");
    let protocol: String = (0..8).rev().map(|i| format!("{:02x}", data[i])).collect();
    p = 8;
    if u32_(&mut p)? != 0x52504C02 {
        return fail("not a Rivals 2 replay (bad LPR magic)");
    }
    let start_ms = u32_(&mut p)?;
    let end_ms = u32_(&mut p)?;
    let nmods = u32_(&mut p)?;
    if nmods > 64 {
        return fail(format!("mod count {nmods}"));
    }
    for _ in 0..nmods {
        fstring(&mut p)?;
    }
    let np = u8_(&mut p)?;
    let stage = fstring(&mut p)?;
    need!(4, "is_favorite");
    p += 4;
    let match_type = u8_(&mut p)?;
    ftext(&mut p)?;
    ftext(&mut p)?;
    let mut players = Vec::new();
    for _ in 0..np {
        let slot = u8_(&mut p)?;
        let character = fstring(&mut p)?;
        let _skin = fstring(&mut p)?;
        let _color = u8_(&mut p)?;
        for _ in 0..3 {
            fstring(&mut p)?; // respawn platform, death effect, critical hit
        }
        players.push((slot, character));
    }
    let mut chunks = Vec::new();
    while p < data.len() {
        let rec = p;
        let size = u32_(&mut p)? as usize;
        if size < 48 {
            return fail(format!("chunk record size {size}"));
        }
        need!(size - 4, "chunk body");
        let rd = |o: usize| u32::from_le_bytes(data[p + o..p + o + 4].try_into().unwrap());
        let idx = rd(0);
        let t0 = rd(4);
        let sn_len = rd(12) as u64 + rd(16) as u64 * 4_294_967_296;
        if sn_len != (size - 24) as u64 {
            return fail(format!("chunk {} snapnet length mismatch", chunks.len()));
        }
        let sn = rec + 24;
        let mut br = BitReader::new(data, sn * 8, (sn + sn_len as usize) * 8);
        let proto = format!("{:08x}{:08x}", br.read(32)?, br.read(32)?);
        let _sess = (br.read(32)?, br.read(32)?);
        let cidx = br.read(31)? as u32;
        let cstart = br.read(31)? as u32;
        if proto != protocol {
            return fail("chunk protocol id mismatch");
        }
        if cidx != idx || cstart != t0 {
            return fail("chunk header mismatch");
        }
        chunks.push(Chunk {
            t0_ms: t0,
            payload_bit: sn * 8 + 190,
            end_bit: (sn + sn_len as usize) * 8,
        });
        p = rec + size;
    }
    Ok(Container {
        header: Header { protocol, start_ms, end_ms, stage, match_type, players },
        chunks,
        data,
    })
}

// ------------------------------------------------------------------ values

/// A decoded field value (the JS's plain() form: interpolation flags and
/// string-pool wrappers already dropped).
#[derive(Debug, Clone, PartialEq)]
enum V {
    Null,
    I(i64),
    F(f64),
    S(Option<String>),
    A(Vec<V>),
    O(Vec<(Arc<str>, V)>),
}

impl V {
    fn get(&self, k: &str) -> Option<&V> {
        match self {
            V::O(f) => f.iter().find(|(n, _)| &**n == k).map(|(_, v)| v),
            _ => None,
        }
    }
    fn int(&self) -> Option<i64> {
        match self {
            V::I(i) => Some(*i),
            V::F(f) if f.fract() == 0.0 => Some(*f as i64),
            _ => None,
        }
    }
    fn str(&self) -> Option<&str> {
        match self {
            V::S(Some(s)) => Some(s),
            _ => None,
        }
    }
    fn arr(&self) -> &[V] {
        match self {
            V::A(a) => a,
            _ => &[],
        }
    }
}

/// timeline merge(): carry the previous state under a new partial one.
fn merge(prev: Option<&V>, nw: &V) -> V {
    match (prev, nw) {
        (Some(V::O(p)), V::O(n)) => {
            let mut out = p.clone();
            for (k, v) in n {
                match out.iter_mut().find(|(ok, _)| ok == k) {
                    Some(slot) => slot.1 = merge(Some(&slot.1), v),
                    None => out.push((k.clone(), merge(None, v))),
                }
            }
            V::O(out)
        }
        (Some(V::A(p)), V::A(n)) if p.len() == n.len() => {
            V::A(p.iter().zip(n).map(|(a, b)| merge(Some(a), b)).collect())
        }
        _ => nw.clone(),
    }
}

// ------------------------------------------------------------------ entity decoder

const TIERS: [i64; 4] = [3, 19, 83, 2_147_483_647];

fn r_int32(r: &mut impl Src, mn: i64, mx: i64) -> R<i64> {
    let span = mx - mn;
    if span < 0 {
        return fail("int32 max<min");
    }
    let w = bitlen(span as u64);
    let raw = r.read(w)? as i64;
    if raw > span {
        return fail(format!("int32 raw {raw} > span {span}"));
    }
    Ok(mn + raw)
}

fn r_uint(r: &mut impl Src, mx: u64) -> R<u64> {
    let v = r.read(bitlen(mx))?;
    if v > mx {
        return fail(format!("uint {v} > max {mx}"));
    }
    Ok(v)
}

fn r_float_raw(r: &mut impl Src) -> R<f64> {
    Ok(f32::from_bits(r.read(32)? as u32) as f64)
}

fn r_double_raw(r: &mut impl Src) -> R<f64> {
    Ok(f64::from_bits(r.read(64)?))
}

fn r_float_range(r: &mut impl Src, mn: f64, mx: f64, step: f64) -> R<f64> {
    if step < 1.1754944e-38 {
        return r_float_raw(r);
    }
    let span = (mx - mn) as f32 as f64;
    let n = (span / step) as f32 as f64;
    if n >= 2_147_483_600.0 {
        return r_float_raw(r);
    }
    let t = n.trunc();
    let cnt = t + if n > t { 1.0 } else { 0.0 };
    let w = bitlen_f(cnt);
    if w == 0 {
        return Ok(mn);
    }
    let full = 2f64.powi(w as i32) - 1.0;
    let q = if w > 23 { step } else { span / full };
    let raw = r.read(w)? as f64;
    Ok((mn + raw * q).min(mx))
}

fn r_double_range(r: &mut impl Src, mn: f64, mx: f64, step: f64) -> R<f64> {
    if step < 2.225073858507201e-308 {
        return r_double_raw(r);
    }
    let span = mx - mn;
    let n = span / step;
    if n >= 9.223372036854776e18 {
        return r_double_raw(r);
    }
    let t = n.trunc();
    let cnt = t.rem_euclid(4_294_967_296.0) + if n > t { 1.0 } else { 0.0 };
    let w = bitlen_f(cnt);
    if w == 0 {
        return Ok(mn);
    }
    let full = 2f64.powi(w as i32) - 1.0;
    let q = if w > 52 { step } else { span / full };
    let raw = r.read(w)? as f64;
    Ok((mn + raw * q).min(mx))
}

fn compressed_value(raw: u64, e: u32, m: u32) -> f64 {
    let sign = (raw >> (e + m)) & 1;
    let exp = (raw >> m) & ((1u64 << e) - 1);
    let man = raw & ((1u64 << m) - 1);
    let bias = (1i64 << (e - 1)) - 1;
    if exp == 0 && man == 0 {
        return if sign == 1 { -0.0 } else { 0.0 };
    }
    let val = (1.0 + man as f64 / 2f64.powi(m as i32)) * 2f64.powi(exp as i32 - bias as i32);
    if sign == 1 {
        -val
    } else {
        val
    }
}

fn r_compressed(r: &mut impl Src, e: u32, m: u32) -> R<f64> {
    Ok(compressed_value(r.read(e + m + 1)?, e, m))
}

fn should(node: &Node, flags: u8) -> bool {
    if flags & 1 != 0 {
        return true;
    }
    match node.cond {
        1 => false,
        2 => flags & 4 != 0,
        3 => flags & 4 == 0,
        4 => flags & 8 != 0,
        5 => flags & 8 == 0,
        6 => flags & 0xC != 0,
        7 => flags & 0xC == 0,
        _ => true,
    }
}

fn float_val(node: &Node, r: &mut impl Src) -> R<f64> {
    match node.mode {
        0 => r_float_range(r, node.fmin, node.fmax, node.fstep),
        2 => {
            let s = r.read(1)?;
            let v = r_float_range(r, 0.0, node.fmax, node.fstep)?;
            Ok(if s != 0 { v } else { -v })
        }
        _ => r_compressed(r, node.exp, node.man),
    }
}

/// A vector component as read: kept raw so it can be re-written exactly.
#[derive(Clone, Copy)]
enum Comp {
    C(u64, u32),
    D(u64),
    Q0(i64),
    Q2(i64),
}

fn vec_raw(node: &Node, i: usize, r: &mut impl Src) -> R<Comp> {
    if node.mode == 1 {
        let w = node.exp + node.man + 1;
        return Ok(Comp::C(r.read(w)?, w));
    }
    if !node.quant.get(i).copied().unwrap_or(false) {
        return Ok(Comp::D(r.read(64)?));
    }
    let qmax = node.qmax.get(i).copied().unwrap_or(0);
    match node.mode {
        0 => Ok(Comp::Q0(r_uint(r, qmax)? as i64)),
        2 => {
            let s = r.read(1)?;
            let mag = r_uint(r, qmax)? as i64;
            Ok(Comp::Q2(if s != 0 { mag } else { -mag }))
        }
        m => fail(format!("vector mode {m}")),
    }
}

fn vec_val(node: &Node, i: usize, c: Comp) -> f64 {
    let step = node.vstep.get(i).copied().unwrap_or(0.0);
    match c {
        Comp::C(v, _) => compressed_value(v, node.exp, node.man),
        Comp::D(v) => f64::from_bits(v),
        Comp::Q0(v) => v as f64 * step + node.vmin.get(i).copied().unwrap_or(0.0),
        Comp::Q2(v) => v as f64 * step,
    }
}

fn vec_put(node: &Node, i: usize, c: Comp, w: &mut Writer) {
    let qbits = bitlen(node.qmax.get(i).copied().unwrap_or(0));
    match c {
        Comp::C(v, n) => w.put(v, n),
        Comp::D(v) => w.put(v, 64),
        Comp::Q0(v) => w.put(v as u64, qbits),
        Comp::Q2(v) => {
            w.put((v >= 0) as u64, 1);
            w.put(v.unsigned_abs(), qbits);
        }
    }
}

fn quat_val(node: &Node, r: &mut impl Src) -> R<V> {
    let mx: u64 = if node.bits < 32 { (1u64 << node.bits) - 1 } else { 0xFFFF_FFFF };
    let big = r_uint(r, 3)? as usize;
    let mut q = [0f64; 4];
    let mut ss = 0.0;
    for (i, qi) in q.iter_mut().enumerate() {
        if i == big {
            continue;
        }
        let raw = r_uint(r, mx)? as f64;
        *qi = ((raw / mx as f64) * 2.0 - 1.0) / std::f64::consts::SQRT_2;
        ss += *qi * *qi;
    }
    q[big] = (1.0 - ss).max(0.0).sqrt();
    Ok(V::A(q.iter().map(|f| V::F(*f)).collect()))
}

fn read_count(r: &mut impl Src) -> R<i64> {
    let tier = r_int32(r, 0, 3)? as usize;
    let lo = if tier > 0 { TIERS[tier - 1] + 1 } else { 0 };
    r_int32(r, lo, TIERS[tier])
}

fn put_count(w: &mut Writer, n: i64) -> R<()> {
    for (t, &hi) in TIERS.iter().enumerate() {
        if n <= hi {
            let lo = if t > 0 { TIERS[t - 1] + 1 } else { 0 };
            w.put(t as u64, 2);
            w.put((n - lo) as u64, bitlen((hi - lo) as u64));
            return Ok(());
        }
    }
    fail(format!("array count {n}"))
}

fn default_reader(node: &Node) -> R<Option<BitReader<'_>>> {
    match &node.default {
        DefaultState::None => Ok(None),
        DefaultState::Missing => fail(format!("default state of {} missing from schema", node.name)),
        DefaultState::Bits(b, n) => Ok(Some(BitReader::new(b, 0, *n))),
    }
}

/// The position and rotation serializers an actor's transform mode writes,
/// in order.
fn transform_keys(xf: &Transforms, mode: i64) -> R<Vec<&Node>> {
    let mut wanted: Vec<&Option<Node>> = Vec::new();
    if mode & 0xFD != 0 {
        wanted.extend([&xf.pos_a, &xf.pos_b]);
    }
    if mode >= 2 {
        wanted.extend([&xf.rot_a, &xf.rot_b]);
    }
    wanted
        .into_iter()
        .map(|n| n.as_ref().ok_or_else(|| DecodeError::Fail("actor transform serializer missing".into())))
        .collect()
}

fn physics(xf: &Transforms) -> R<(&Node, &Node)> {
    match (&xf.angvel, &xf.vel) {
        (Some(a), Some(v)) => Ok((a, v)),
        _ => fail("physics actor without velocity serializers"),
    }
}

struct Dec<'a> {
    pools: &'a [Vec<String>],
}

impl Dec<'_> {
    fn string_val(&self, node: &Node, r: &mut impl Src, keep: bool) -> R<V> {
        if node.poolable && r.read(1)? != 0 {
            let cap = node.capacity;
            if node.pool < 0 || cap <= 0 {
                return fail(format!("pooled string without pool ({})", node.name));
            }
            let idx = r_int32(r, 0, cap - 1)? as usize;
            if !keep {
                return Ok(V::Null);
            }
            let s = self
                .pools
                .get(node.pool as usize)
                .and_then(|l| l.get(idx))
                .cloned();
            return Ok(V::S(s));
        }
        let mut buf = Vec::new();
        loop {
            let b = r_uint(r, 0xFF)? as u8;
            if b == 0 {
                break;
            }
            buf.push(b);
            if buf.len() > 4096 {
                return fail(format!("inline string too long ({})", node.name));
            }
        }
        Ok(if keep {
            V::S(Some(String::from_utf8_lossy(&buf).into_owned()))
        } else {
            V::Null
        })
    }

    fn leaf(&self, node: &Node, r: &mut impl Src, keep: bool) -> R<V> {
        if node.kind == K::Bool {
            return Ok(V::I(r.read(1)? as i64));
        }
        if node.interp {
            r.read(1)?; // interpolation flag
        }
        let v = match node.kind {
            K::Int32 => V::I(r_int32(r, node.imin, node.imax)?),
            K::EntityIndex => V::I(r_int32(r, -1, node.imax)?),
            K::Float => V::F(float_val(node, r)?),
            K::Double => V::F(match node.mode {
                0 => r_double_range(r, node.fmin, node.fmax, node.fstep)?,
                2 => {
                    let s = r.read(1)?;
                    let v = r_double_range(r, 0.0, node.fmax, node.fstep)?;
                    if s != 0 {
                        v
                    } else {
                        -v
                    }
                }
                _ => r_compressed(r, node.exp, node.man)?,
            }),
            K::Vector2 | K::Vector3 | K::Vector3d => {
                let mut out = Vec::with_capacity(node.quant.len());
                for i in 0..node.quant.len() {
                    let c = vec_raw(node, i, r)?;
                    out.push(V::F(vec_val(node, i, c)));
                }
                V::A(out)
            }
            K::Rotator => {
                let mut out = Vec::with_capacity(node.components.len());
                for c in &node.components {
                    out.push(self.leaf(c, r, keep)?);
                }
                V::A(out)
            }
            K::VariableFloat => {
                let e = r_uint(r, 31)? as u32;
                if e == 31 {
                    V::F(r_compressed(r, 8, 23)?)
                } else if e > 0 {
                    V::I(r_uint(r, (1u64 << e) - 1)? as i64)
                } else {
                    V::I(0)
                }
            }
            K::Str => self.string_val(node, r, keep)?,
            K::Quat => quat_val(node, r)?,
            k => return fail(format!("no leaf reader for {k:?} ({})", node.name)),
        };
        Ok(if keep { v } else { V::Null })
    }

    /// flat (vt+56): consume from baseline `b`, mirror into `w`, return values.
    fn flat(&self, node: &Node, flags: u8, b: &mut BitReader, mut w: Option<&mut Writer>, keep: bool) -> R<V> {
        if node.is_struct() {
            let mut out = Vec::new();
            for c in &node.children {
                let v = if c.dim == 1 {
                    self.flat(&c.node, flags, b, w.as_deref_mut(), keep)?
                } else {
                    let mut vals = Vec::with_capacity(c.dim);
                    for _ in 0..c.dim {
                        vals.push(self.flat(&c.node, flags, b, w.as_deref_mut(), keep)?);
                    }
                    V::A(vals)
                };
                if keep {
                    out.push((c.node.name.clone(), v));
                }
            }
            if node.kind == K::Actor {
                self.flat_actor_tail(node, flags, b, w, keep, &mut out)?;
            }
            return Ok(if keep { V::O(out) } else { V::Null });
        }
        if node.kind == K::Array {
            let n = read_count(&mut Tee { r: b, w: w.as_deref_mut() })?;
            let elem = node.elem.as_deref().ok_or_else(|| DecodeError::Fail("array without elem".into()))?;
            let mut out = Vec::new();
            for _ in 0..n {
                let v = self.flat(elem, flags, b, w.as_deref_mut(), keep)?;
                if keep {
                    out.push(v);
                }
            }
            return Ok(if keep { V::A(out) } else { V::Null });
        }
        if should(node, flags) {
            self.leaf(node, &mut Tee { r: b, w }, keep)
        } else {
            Ok(V::Null)
        }
    }

    fn flat_actor_tail(
        &self,
        node: &Node,
        flags: u8,
        b: &mut BitReader,
        mut w: Option<&mut Writer>,
        keep: bool,
        out: &mut Vec<(Arc<str>, V)>,
    ) -> R<()> {
        let xf = node.transforms.as_deref().ok_or_else(|| DecodeError::Fail("actor without transforms".into()))?;
        let mode = node.mode;
        let mut push = |n: &Node, v: V| {
            if keep {
                out.push((n.name.clone(), v));
            }
        };
        for n in transform_keys(xf, mode)? {
            let v = self.flat(n, flags, b, w.as_deref_mut(), keep)?;
            push(n, v);
        }
        if mode == 4 {
            let z = Tee { r: b, w: w.as_deref_mut() }.read(1)?;
            if z == 0 {
                let (av, v) = physics(xf)?;
                self.flat(av, flags, b, w.as_deref_mut(), false)?;
                self.flat(v, flags, b, w.as_deref_mut(), false)?;
            }
        }
        for c in &node.components {
            let v = self.flat(c, flags, b, w.as_deref_mut(), keep)?;
            push(c, v);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn disp(
        &self,
        node: &Node,
        bflags: u8,
        cflags: u8,
        r: &mut BitReader,
        b: Option<&mut BitReader>,
        w: &mut Writer,
        keep: bool,
    ) -> R<V> {
        if node.kind == K::Bool {
            let mut bb = if should(node, bflags) { b } else { None };
            if should(node, cflags) {
                if let Some(bb) = bb.as_deref_mut() {
                    bb.read(1)?;
                }
                let v = r.read(1)?;
                w.put(v, 1);
                return Ok(V::I(v as i64));
            }
            if let Some(bb) = bb {
                self.flat(node, bflags, bb, None, false)?;
            }
            return Ok(V::Null);
        }
        let bb = if should(node, bflags) { b } else { None };
        if !should(node, cflags) {
            if let Some(bb) = bb {
                self.flat(node, bflags, bb, None, false)?;
            }
            return Ok(V::Null);
        }
        if let Some(bb) = bb {
            return self.changed_or_copied(node, bflags, cflags, r, bb, w, keep);
        }
        // no baseline: a struct starts from its default state
        let mut owned = if node.is_struct() { default_reader(node)? } else { None };
        match owned.as_mut() {
            Some(bb) => self.changed_or_copied(node, 1, cflags, r, bb, w, keep),
            None => self.body(node, 1, cflags, r, None, w, keep),
        }
    }

    /// One bit: decode a changed body against the baseline, or copy the
    /// baseline's value as-is.
    #[allow(clippy::too_many_arguments)]
    fn changed_or_copied(
        &self,
        node: &Node,
        bflags: u8,
        cflags: u8,
        r: &mut BitReader,
        bb: &mut BitReader,
        w: &mut Writer,
        keep: bool,
    ) -> R<V> {
        if r.read(1)? != 0 {
            return self.body(node, bflags, cflags, r, Some(bb), w, keep);
        }
        self.flat(node, bflags, bb, Some(w), keep)
    }

    #[allow(clippy::too_many_arguments)]
    fn body(
        &self,
        node: &Node,
        bflags: u8,
        cflags: u8,
        r: &mut BitReader,
        mut b: Option<&mut BitReader>,
        w: &mut Writer,
        keep: bool,
    ) -> R<V> {
        match node.kind {
            K::Actor | K::Object => {
                let mut out = Vec::new();
                for c in &node.children {
                    let v = if c.dim == 1 {
                        self.disp(&c.node, bflags, cflags, r, b.as_deref_mut(), w, keep)?
                    } else {
                        let mut vals = Vec::with_capacity(c.dim);
                        for _ in 0..c.dim {
                            vals.push(self.disp(&c.node, bflags, cflags, r, b.as_deref_mut(), w, keep)?);
                        }
                        V::A(vals)
                    };
                    if keep {
                        out.push((c.node.name.clone(), v));
                    }
                }
                if node.kind == K::Actor {
                    self.actor_tail(node, bflags, cflags, r, b, w, keep, &mut out)?;
                }
                Ok(if keep { V::O(out) } else { V::Null })
            }
            K::Array => self.array(node, bflags, cflags, r, b, w, keep),
            K::Vector2 | K::Vector3 | K::Vector3d => self.vector_body(node, r, b, w, keep),
            K::Rotator => {
                if node.interp {
                    if let Some(b) = b.as_deref_mut() {
                        b.read(1)?;
                    }
                    let d = r.read(1)?;
                    w.put(d, 1);
                }
                let mut out = Vec::new();
                for c in &node.components {
                    out.push(self.disp(c, bflags, cflags, r, b.as_deref_mut(), w, keep)?);
                }
                Ok(if keep { V::A(out) } else { V::Null })
            }
            _ => {
                if let Some(b) = b {
                    self.leaf(node, b, false)?;
                }
                self.leaf(node, &mut Tee { r, w: Some(w) }, keep)
            }
        }
    }

    fn vector_body(&self, node: &Node, r: &mut BitReader, b: Option<&mut BitReader>, w: &mut Writer, keep: bool) -> R<V> {
        let n = node.quant.len();
        let mut b = b;
        if node.interp {
            if let Some(b) = b.as_deref_mut() {
                b.read(1)?;
            }
            let d = r.read(1)?;
            w.put(d, 1);
        }
        let mut comps = Vec::with_capacity(n);
        match b {
            None => {
                for i in 0..n {
                    comps.push(vec_raw(node, i, r)?);
                }
            }
            Some(b) => {
                let mut base = Vec::with_capacity(n);
                for i in 0..n {
                    base.push(vec_raw(node, i, b)?);
                }
                for (i, bc) in base.into_iter().enumerate() {
                    if r.read(1)? == 0 {
                        comps.push(bc);
                        continue;
                    }
                    let q = node.quant.get(i).copied().unwrap_or(false);
                    let dmax = node.dmax.get(i).copied().unwrap_or(0);
                    let qmax = node.qmax.get(i).copied().unwrap_or(0);
                    if node.kind == K::Vector3d && node.mode != 1 && q && dmax < qmax && r.read(1)? != 0 {
                        let s = r.read(1)?;
                        let mag = r_uint(r, dmax)? as i64;
                        let d = if s != 0 { mag } else { -mag };
                        comps.push(match bc {
                            Comp::Q0(v) => Comp::Q0(v + d),
                            Comp::Q2(v) => Comp::Q2(v + d),
                            other => other,
                        });
                    } else {
                        comps.push(vec_raw(node, i, r)?);
                    }
                }
            }
        }
        for (i, c) in comps.iter().enumerate() {
            vec_put(node, i, *c, w);
        }
        Ok(if keep {
            V::A(comps.iter().enumerate().map(|(i, c)| V::F(vec_val(node, i, *c))).collect())
        } else {
            V::Null
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn actor_tail(
        &self,
        node: &Node,
        bflags: u8,
        cflags: u8,
        r: &mut BitReader,
        mut b: Option<&mut BitReader>,
        w: &mut Writer,
        keep: bool,
        out: &mut Vec<(Arc<str>, V)>,
    ) -> R<()> {
        let xf = node.transforms.as_deref().ok_or_else(|| DecodeError::Fail("actor without transforms".into()))?;
        let mode = node.mode;
        for n in transform_keys(xf, mode)? {
            let v = self.disp(n, bflags, cflags, r, b.as_deref_mut(), w, keep)?;
            if keep && v != V::Null {
                out.push((n.name.clone(), v));
            }
        }
        if mode == 4 {
            let z = r.read(1)?;
            w.put(z, 1);
            let bz = match b.as_deref_mut() {
                Some(b) => b.read(1)?,
                None => 1,
            };
            let (av, v) = physics(xf)?;
            if z != 0 {
                if bz == 0 {
                    if let Some(b) = b.as_deref_mut() {
                        self.flat(av, bflags, b, None, false)?;
                        self.flat(v, bflags, b, None, false)?;
                    }
                }
            } else {
                let mut base = if bz == 0 { b.as_deref_mut() } else { None };
                self.disp(av, bflags, cflags, r, base.as_deref_mut(), w, false)?;
                self.disp(v, bflags, cflags, r, base, w, false)?;
            }
        }
        for c in &node.components {
            let v = self.disp(c, bflags, cflags, r, b.as_deref_mut(), w, keep)?;
            if keep {
                out.push((c.name.clone(), v));
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn array(
        &self,
        node: &Node,
        bflags: u8,
        cflags: u8,
        r: &mut BitReader,
        mut b: Option<&mut BitReader>,
        w: &mut Writer,
        keep: bool,
    ) -> R<V> {
        let elem = node.elem.as_deref().ok_or_else(|| DecodeError::Fail("array without elem".into()))?;
        let mut bcount = 0;
        let n = match b.as_deref_mut() {
            Some(b) => {
                bcount = read_count(b)?;
                if r.read(1)? != 0 {
                    read_count(r)?
                } else {
                    bcount
                }
            }
            None => read_count(r)?,
        };
        put_count(w, n)?;
        let mut out = Vec::new();
        for i in 0..n {
            let base = if i < bcount { b.as_deref_mut() } else { None };
            let v = self.disp(elem, bflags, cflags, r, base, w, keep)?;
            if keep {
                out.push(v);
            }
        }
        if let Some(b) = b {
            for _ in n..bcount {
                self.flat(elem, bflags, b, None, false)?;
            }
        }
        Ok(if keep { V::A(out) } else { V::Null })
    }
}

// ------------------------------------------------------------------ record walker

fn context_flags(u16: i64, players: &[bool]) -> u8 {
    let mut f = 0;
    if u16 >= 0 {
        f |= 8;
        if players.get(u16 as usize).copied().unwrap_or(false) {
            f |= 2;
        }
    }
    f
}

struct Ent {
    ty: usize,
    u16: i64,
    bits: Bits,
    values: V,
    had_base: bool,
}

struct Slot {
    players: Vec<bool>,
    mapping: Vec<i64>,
    ids: Vec<i64>,
    u16s: Vec<i64>,
    ec: i64,
    scene: i64,
    turn: i64,
    pdata: HashMap<i64, f64>,
    entities: BTreeMap<usize, Ent>,
}

impl Slot {
    fn new(b: &Build) -> Self {
        Slot {
            players: vec![false; b.max_players],
            mapping: vec![-1; b.max_players],
            ids: vec![-1; b.max_entities as usize],
            u16s: vec![-1; b.max_entities as usize],
            ec: 0,
            scene: -1,
            turn: -1,
            pdata: HashMap::new(),
            entities: BTreeMap::new(),
        }
    }

    fn owner_min(&self) -> i64 {
        if self.ec != 0 {
            return -1;
        }
        let mut seen: Option<i64> = None;
        for i in 0..self.players.len() {
            if !self.players[i] {
                continue;
            }
            let m = self.mapping[i];
            if m < 0 {
                continue;
            }
            if m == i as i64 {
                return -1;
            }
            match seen {
                None => seen = Some(m),
                Some(s) if s != m => return -1,
                _ => {}
            }
        }
        seen.unwrap_or(-1)
    }
}

fn sane(s: &str) -> bool {
    s.chars()
        .all(|c| !((c < '\u{20}' && c != '\t' && c != '\n' && c != '\r') || c == '\u{7f}'))
}

struct Walker<'b> {
    b: &'b Build,
    pools: Vec<Vec<String>>,
    pool_index: Vec<HashMap<String, usize>>,
    keep: Vec<bool>,
}

struct EntryInfo {
    idx: usize,
    u16: i64,
    ty: usize,
    inherit: bool,
}

impl<'b> Walker<'b> {
    fn new(b: &'b Build, keep: Vec<bool>) -> Self {
        Walker {
            b,
            pools: (0..b.n_pools).map(|_| vec![String::new()]).collect(),
            pool_index: (0..b.n_pools)
                .map(|_| HashMap::from([(String::new(), 0usize)]))
                .collect(),
            keep,
        }
    }

    fn pool_delta(&mut self, br: &mut BitReader) -> R<()> {
        if !br.bit()? {
            return Ok(());
        }
        for pool in 0..self.b.n_pools {
            if !br.bit()? {
                continue;
            }
            let mut idx = br.read(self.b.pool_width(pool))? as usize;
            loop {
                let s = String::from_utf8_lossy(&br.cstring()?).into_owned();
                if !sane(&s) {
                    return fail(format!("pool {pool} insane string @{}", br.p));
                }
                let lst = &mut self.pools[pool];
                if idx >= lst.len() {
                    let map = &mut self.pool_index[pool];
                    let got = match map.get(&s) {
                        Some(g) => *g,
                        None => {
                            lst.push(s.clone());
                            map.insert(s, lst.len() - 1);
                            lst.len() - 1
                        }
                    };
                    if got != idx {
                        return fail(format!("pool {pool} id {idx} != find_or_add {got}"));
                    }
                }
                if !br.bit()? {
                    break;
                }
                idx += 1;
            }
        }
        Ok(())
    }

    fn players(&self, br: &mut BitReader, base: Option<&Slot>) -> R<Slot> {
        let cap = self.b.max_players;
        let mut slot = Slot::new(self.b);
        let changed = match base {
            Some(_) => br.bit()?,
            None => true,
        };
        let mut ids = vec![false; cap];
        if changed {
            let count = br.int32(0, cap as i64)?;
            for _ in 0..count {
                ids[br.int32(0, cap as i64 - 1)? as usize] = true;
            }
        } else if let Some(base) = base {
            ids = base.players.clone();
        }
        let mut mapping = vec![-1i64; cap];
        for i in 0..cap {
            if !ids[i] {
                continue;
            }
            mapping[i] = if br.bit()? {
                br.int32(0, cap as i64 - 1)?
            } else if let (false, Some(base)) = (changed, base) {
                base.mapping[i]
            } else {
                i as i64
            };
        }
        slot.players = ids;
        slot.mapping = mapping;
        Ok(slot)
    }

    fn entity_entry(&self, br: &mut BitReader, idx: usize, base: Option<&Slot>, ec: i64) -> R<EntryInfo> {
        let bp = base.filter(|b| b.ids[idx] >= 0);
        let (mut u16_inh, mut id_inh) = (false, false);
        if let Some(base) = bp {
            if br.bit()? {
                return Ok(EntryInfo {
                    idx,
                    u16: base.u16s[idx],
                    ty: base.ids[idx] as usize,
                    inherit: true,
                });
            }
            u16_inh = br.bit()?;
            id_inh = br.bit()?;
        }
        let cap = self.b.max_players;
        br.bit()?; // flag1: unchanged since the previous send
        if ec < 0 {
            br.bit()?; // flag4
        }
        if self.b.flags & 8 != 0 {
            br.read(cap as u32)?; // owners
        } else {
            br.bit()?;
        }
        br.bit()?; // flag 0x10
        let u16 = match (u16_inh, bp) {
            (true, Some(base)) => base.u16s[idx],
            _ => {
                if br.bit()? {
                    br.int32(0, cap as i64 - 1)?
                } else {
                    -1
                }
            }
        };
        let ty = match (id_inh, bp) {
            (true, Some(base)) => base.ids[idx],
            _ => br.int32(0, self.b.entity_names.len() as i64 - 1)?,
        };
        Ok(EntryInfo { idx, u16, ty: ty as usize, inherit: id_inh })
    }

    fn entity_body(&self, br: &mut BitReader, info: &EntryInfo, cur: &Slot, base: Option<&Slot>) -> R<Ent> {
        let base_ent = match base {
            Some(b) if info.inherit => b.entities.get(&info.idx),
            _ => None,
        };
        let cflags = context_flags(info.u16, &cur.players);
        let (bflags, mut breader) = match (base_ent, base) {
            (Some(e), Some(b)) => (
                context_flags(e.u16, &b.players),
                Some(BitReader::new(&e.bits.bytes, 0, e.bits.nbits)),
            ),
            _ => (0, None),
        };
        let node = self
            .b
            .entity_types
            .get(info.ty)
            .ok_or_else(|| DecodeError::Fail(format!("entity type {}", info.ty)))?;
        let keep = self.keep.get(info.ty).copied().unwrap_or(false);
        let mut w = Writer::default();
        let dec = Dec { pools: &self.pools };
        let start = br.p;
        let values = dec
            .disp(node, bflags, cflags, br, breader.as_mut(), &mut w, keep)
            .map_err(|e| {
                DecodeError::Fail(format!(
                    "entity {} ({}) body: {e} @{start}",
                    info.idx, self.b.entity_names[info.ty]
                ))
            })?;
        Ok(Ent {
            ty: info.ty,
            u16: info.u16,
            bits: w.result(),
            values,
            had_base: base_ent.is_some(),
        })
    }

    fn entity_pass(&self, br: &mut BitReader, cur: &mut Slot, base: Option<&Slot>, which: u8) -> R<()> {
        let maxe = self.b.max_entities as usize;
        let mut last: i64 = -1;
        loop {
            let idx = if br.bit()? {
                let mut idx = (last + 1) as usize;
                if let Some(base) = base {
                    while idx < maxe && (base.ids[idx] < 0 || which != 0) {
                        idx += 1;
                    }
                }
                if idx >= maxe {
                    return fail(format!("entity scan exhausted @{}", br.p));
                }
                idx
            } else {
                let i = br.int32(-1, maxe as i64 - 1)?;
                if i < 0 {
                    return Ok(());
                }
                i as usize
            };
            let info = self.entity_entry(br, idx, base, cur.ec)?;
            let ent = self.entity_body(br, &info, cur, base)?;
            cur.ids[idx] = ent.ty as i64;
            cur.u16s[idx] = ent.u16;
            cur.entities.insert(idx, ent);
            last = idx as i64;
        }
    }

    fn events(&self, br: &mut BitReader, turn: i64, base: Option<&Slot>) -> R<()> {
        let cap = self.b.max_players;
        for _ in 0..self.b.max_events {
            if !br.bit()? {
                return Ok(());
            }
            let tid = br.int32(0, self.b.n_event_types - 1)?;
            if self.b.flags & 8 != 0 {
                br.read(cap as u32)?;
            } else {
                br.bit()?;
            }
            let tf = *self
                .b
                .event_turn_flags
                .get(&tid)
                .ok_or_else(|| DecodeError::Fail(format!("event age flag unknown for type {tid}")))?;
            if tf && !br.bit()? {
                let hi = base.map(|b| wrap_sub(turn, b.turn)).unwrap_or(0x400);
                br.int32(1, hi)?;
            }
            let node = self
                .b
                .event_types
                .get(tid as usize)
                .and_then(|n| n.as_ref())
                .ok_or_else(|| DecodeError::Fail(format!("no event serializer for type {tid}")))?;
            let dec = Dec { pools: &self.pools };
            dec.disp(node, 1, 1, br, None, &mut Writer::default(), false)?;
        }
        fail("events list exceeded max_events")
    }

    fn sim_times(&self, br: &mut BitReader, base: Option<&Slot>, cur: &Slot) -> R<Option<HashMap<i64, f64>>> {
        if self.b.flags & 0x14 == 0 {
            return Ok(None);
        }
        let cap = self.b.max_players as i64;
        let tick = self.b.tick_rate as f64;
        let p_ = (1000.0 / tick).ceil() as i64;
        let om = cur.owner_min();
        let mut pos = if om >= 0 { om } else { 0 };
        let mut out = HashMap::new();
        let mut more = br.bit()?;
        loop {
            let pid;
            if more {
                if pos >= cap {
                    break;
                }
                pid = pos;
            } else {
                pid = br.int32(-1, cap - 1)?;
                if pid < 0 {
                    break;
                }
                if pid <= pos {
                    return fail(format!("sim-times pid {pid} <= pos {pos}"));
                }
            }
            let bv = match base {
                Some(b) if self.b.flags & 4 != 0 => b.pdata.get(&pid).copied(),
                _ => None,
            };
            let (t, sub);
            match bv {
                Some(bv) if bv >= 0.0 && bv < MOD as f64 => {
                    t = if br.bit()? {
                        wrap_add(bv.trunc() as i64, self.b.ticks_per_send)
                    } else {
                        br.turn()?
                    };
                    sub = if br.bit()? {
                        br.int32(0, p_ - 1)?
                    } else {
                        (((bv - bv.floor()) * (1000.0 / tick)).round() as i64).min(p_ - 1)
                    };
                }
                _ => {
                    t = br.turn()?;
                    sub = br.int32(0, p_ - 1)?;
                }
            }
            out.insert(pid, t as f64 + sub as f64 / p_ as f64);
            pos = if om < 0 { pid + 1 } else { cap };
            more = br.bit()?;
        }
        Ok(Some(out))
    }

    fn record(&mut self, br: &mut BitReader, turn: i64, base: Option<&Slot>) -> R<Slot> {
        self.pool_delta(br)?;
        let mut slot = self.players(br, base)?;
        let b = self.b;
        if br.bit()? {
            let tick = br.turn()?;
            slot.ec = wrap_sub(tick, turn);
            if br.bit()? {
                br.int32(-1, b.max_entities - 1)?; // e8
            }
            if br.bit()? {
                br.int32(-1, b.f0_max)?; // f0
            }
            br.int32(0, (b.lagcomp_ms / 1000.0 * b.tick_rate as f64).trunc() as i64)?; // f4
        }
        slot.scene = match base {
            Some(bs) if !br.bit()? => bs.scene,
            _ => br.int32(-1, b.n_scenes - 1)?,
        };
        for which in [1u8, 0] {
            self.entity_pass(br, &mut slot, base, which)?;
        }
        self.events(br, turn, base)?;
        if let Some(st) = self.sim_times(br, base, &slot)? {
            slot.pdata = st;
        }
        slot.turn = turn;
        Ok(slot)
    }
}

// ------------------------------------------------------------------ result extraction

#[derive(Default, Clone)]
struct PlayerState {
    name: Option<String>,
    tag: Option<String>,
    stocks: Option<i64>,
    wins: Option<i64>,
    history: Vec<bool>,
}

fn player_state(v: &V) -> PlayerState {
    PlayerState {
        name: v.get("DisplayName").and_then(|x| x.str()).map(str::to_string),
        tag: v.get("PlayerTagName").and_then(|x| x.str()).map(str::to_string),
        stocks: v.get("StocksRemaining").and_then(V::int),
        wins: v.get("Wins").and_then(V::int),
        history: v
            .get("MatchHistory")
            .map(|h| {
                h.arr()
                    .iter()
                    .filter_map(|m| m.get("bMatchVictory").and_then(V::int).map(|x| x != 0))
                    .collect()
            })
            .unwrap_or_default(),
    }
}

fn decode_result(rpl: &Container, b: &Build) -> R<DecodedReplay> {
    let names = &b.entity_names;
    let gs_ty = names.iter().position(|n| n == "rivalsgamestateentity");
    let pl_ty = names.iter().position(|n| n == "rivalsplayerentity");
    let keep: Vec<bool> = (0..names.len())
        .map(|i| Some(i) == gs_ty || Some(i) == pl_ty)
        .collect();
    // A character: an entity with a simulated position that isn't one of the
    // game's own bookkeeping entities or an article (timeline extractFrame).
    let is_char: Vec<bool> = b
        .entity_types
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
        .collect();

    let chunk = rpl
        .chunks
        .last()
        .ok_or_else(|| DecodeError::Fail("replay has no chunks".into()))?;
    let mut walker = Walker::new(b, keep.clone());
    let mut defaults: HashMap<usize, V> = HashMap::new();
    let mut states: HashMap<usize, (usize, V)> = HashMap::new();
    let mut br = BitReader::new(rpl.data, chunk.payload_bit, chunk.end_bit);
    let turn0 = cround(b.tick_rate as f64 * chunk.t0_ms as f64 / 1000.0).rem_euclid(MOD);
    let mut slot: Option<Slot> = None;
    let mut first_players: Option<HashMap<i64, PlayerState>> = None;
    // as compact.py: names are the first non-empty ones seen (a player who
    // drops at the end loses theirs), and the match counts as finished if
    // its end frame was set at any point
    let mut seen_names: HashMap<i64, String> = HashMap::new();
    let mut seen_tags: HashMap<i64, String> = HashMap::new();
    let mut finished = false;
    let mut records = 0usize;
    while br.remaining() >= 8 {
        let t = slot
            .as_ref()
            .map(|s| wrap_add(s.turn, b.ticks_per_send))
            .unwrap_or(turn0);
        let next = match walker.record(&mut br, t, slot.as_ref()) {
            Ok(s) => s,
            // The JS stops at the first record it can't follow and keeps
            // what came before; so do we, as long as something decoded.
            Err(_) if records > 0 => break,
            Err(e) => return Err(e),
        };
        records += 1;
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
            states.insert(*idx, (ent.ty, merge(Some(&start), &ent.values)));
        }
        states.retain(|idx, _| next.entities.contains_key(idx));
        let now = players_by_slot(&states, &next, pl_ty);
        for (s, p) in &now {
            if let Some(n) = p.name.as_ref().filter(|n| !n.is_empty()) {
                seen_names.entry(*s).or_insert_with(|| n.clone());
            }
            if let Some(t) = p.tag.as_ref().filter(|t| !t.is_empty()) {
                seen_tags.entry(*s).or_insert_with(|| t.clone());
            }
        }
        if first_players.is_none() {
            first_players = Some(now);
        }
        if let Some(g) = gs_ty {
            finished |= states.values().any(|(ty, v)| {
                *ty == g
                    && v.get("GameplaySession")
                        .and_then(|s| s.get("MatchEndFrame"))
                        .and_then(V::int)
                        .is_some_and(|f| f >= 0)
            });
        }
        slot = Some(next);
    }
    let slot = slot.ok_or_else(|| DecodeError::Fail("no records in last chunk".into()))?;

    let last_players = players_by_slot(&states, &slot, pl_ty);
    let first_players = first_players.unwrap_or_default();
    let gs = gs_ty.and_then(|g| states.values().find(|(ty, _)| *ty == g).map(|(_, v)| v.clone()));
    let gsv = gs.unwrap_or(V::Null);
    let ranks: Vec<Option<i64>> = gsv
        .get("PlayerRanks")
        .map(|r| {
            r.arr()
                .iter()
                .map(|x| x.get("Value").and_then(V::int).or_else(|| x.int()))
                .collect()
        })
        .unwrap_or_default();
    let tourney = gsv.get("TourneyModeEnabled").and_then(V::int).map(|x| x != 0);
    let wins_required = gsv.get("WinsRequired").and_then(V::int);

    // characters per slot: the lowest-numbered character entity in it
    let mut chars: BTreeMap<i64, String> = BTreeMap::new();
    for ent in slot.entities.values() {
        if ent.u16 >= 0 && is_char.get(ent.ty).copied().unwrap_or(false) {
            chars.entry(ent.u16).or_insert_with(|| names[ent.ty].clone());
        }
    }
    let header_char = |s: i64| {
        rpl.header
            .players
            .iter()
            .find(|(hs, _)| *hs as i64 == s)
            .map(|(_, c)| c.rsplit([':', '.', '/']).next().unwrap_or(c).to_lowercase())
    };
    let mut slots: Vec<i64> = chars.keys().copied().collect();
    if slots.is_empty() {
        slots = rpl.header.players.iter().map(|(s, _)| *s as i64).collect();
    }
    let players = slots
        .into_iter()
        .map(|s| {
            let last = last_players.get(&s).cloned().unwrap_or_default();
            let first = first_players.get(&s);
            let won = match first {
                Some(f) if last.history.len() > f.history.len() => last.history.last().copied(),
                _ => None,
            };
            let rank = ranks.get(s as usize).copied().flatten().filter(|r| *r >= 0);
            DecodedPlayer {
                slot: s,
                character: chars.get(&s).cloned().or_else(|| header_char(s)),
                tag: seen_tags.get(&s).cloned(),
                online_name: seen_names.get(&s).cloned(),
                rank,
                won,
                stocks: last.stocks,
                set_wins: last.wins,
                set_history: last.history,
            }
        })
        .collect();
    Ok(DecodedReplay {
        protocol: b.protocol.clone(),
        game_version: b.version.clone(),
        match_type: rpl.header.match_type,
        finished,
        tourney,
        wins_required: if tourney == Some(true) { wins_required } else { None },
        players,
    })
}

fn players_by_slot(states: &HashMap<usize, (usize, V)>, slot: &Slot, pl_ty: Option<usize>) -> HashMap<i64, PlayerState> {
    let mut out = HashMap::new();
    let Some(pl) = pl_ty else { return out };
    for (idx, (ty, v)) in states {
        if *ty != pl {
            continue;
        }
        if let Some(e) = slot.entities.get(idx) {
            if e.u16 >= 0 {
                out.insert(e.u16, player_state(v));
            }
        }
    }
    out
}

// ------------------------------------------------------------------ tests

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bit_reader_reads_msb_first_across_bytes() {
        let d = [0b1010_1100u8, 0b0101_0011];
        let mut r = BitReader::new(&d, 0, 16);
        assert_eq!(r.read(3).unwrap(), 0b101);
        assert_eq!(r.read(7).unwrap(), 0b01100_01);
        assert_eq!(r.read(6).unwrap(), 0b010011);
        assert!(r.read(1).is_err());
    }

    #[test]
    fn writer_round_trips_counts() {
        for n in [0, 3, 4, 19, 20, 83, 84, 5000] {
            let mut w = Writer::default();
            put_count(&mut w, n).unwrap();
            let bits = w.result();
            let mut r = BitReader::new(&bits.bytes, 0, bits.nbits);
            assert_eq!(read_count(&mut r).unwrap(), n);
            assert_eq!(r.remaining(), 0);
        }
    }

    #[test]
    fn bundled_builds_parse() {
        let store = BuildStore::new(None, false);
        for (p, _) in BUNDLED {
            let b = store.get(p).expect("bundled build parses");
            assert_eq!(b.protocol(), *p);
            assert!(b.entity_names.iter().any(|n| n == "rivalsplayerentity"));
        }
        assert!(matches!(
            store.get("0000000000000000"),
            Err(DecodeError::Unsupported(_))
        ));
    }

    #[test]
    fn aliased_builds_use_their_source_schema() {
        let store = BuildStore::new(None, false);
        for (p, src) in ALIASES {
            let b = store.get(p).expect("aliased build loads without fetching");
            assert_eq!(b.protocol(), *p);
            let s = store.get(src).unwrap();
            assert_eq!(b.entity_names, s.entity_names);
        }
    }

    #[test]
    fn not_a_replay_fails_cleanly() {
        let store = BuildStore::new(None, false);
        assert!(store.decode(b"definitely not a replay file").is_err());
        assert!(store.decode(&[]).is_err());
    }

    /// Decodes real replays when `RIVALS_REPLAY_DIR` points at a folder of
    /// them (they hold other players' names, so none are checked in): every
    /// supported one must decode, and a finished 1v1 must have one winner.
    #[test]
    fn real_replays_decode() {
        let Ok(dir) = std::env::var("RIVALS_REPLAY_DIR") else { return };
        let store = BuildStore::new(None, false);
        let mut n = 0;
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let path = e.path();
            if path.extension().and_then(|x| x.to_str()) != Some("rpl") {
                continue;
            }
            match store.decode_file(&path) {
                Err(DecodeError::Unsupported(_)) => continue,
                Err(e) => panic!("{}: {e}", path.display()),
                Ok(d) => {
                    n += 1;
                    eprintln!("{}: {:?}", path.display(), d);
                    if d.finished && d.players.len() == 2 {
                        assert!(d.winner().is_some(), "{}: no winner", path.display());
                    }
                }
            }
        }
        eprintln!("decoded {n} replays");
    }
}
