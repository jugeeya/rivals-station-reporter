//! Set state machine + stats producer — port of the bottom half of
//! `rivals_stats.py` (`_SetMachine`, `StatsProducer`).
//!
//! Groups per-game results into sets and writes the same JSON files the old
//! UE4SS mod wrote (`current.json`, `live.json`, `sets/*.json`) into an output
//! dir the app owns. A GameN reset (a fresh Game1), an idle timeout, or
//! shutdown bounds a set. The forwarder then ships those files — and the
//! snapshot feeds the UI directly.
//!
//! `StatsProducer` treats a game's replay as required, not optional: the save
//! flushes a game's stats before its replay file is visible on disk (see the
//! comments on `StatsProducer::poll`), so a freshly-detected game is held as
//! `pending` until its replay shows up (or a timeout forces it through
//! without one), rather than being recorded on the spot with an incomplete
//! picture.
//!
//! The open set and any pending game live only in memory until the set
//! finalizes - a crash or restart before then would otherwise silently lose
//! every game played so far (the stats-diff that produced them can't be
//! replayed). Both are journaled to `open-set.json` in the output dir
//! whenever either changes, and reloaded on startup; see the "Journal"
//! section near the bottom of this file for the on-disk shape and the
//! staleness rule that decides whether a found journal is resumed or
//! finalized as a completed set.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::live_reader::{LiveGame, LiveLog, LiveReader};
use crate::replay_decode::{read_header, BuildStore, DecodeError, DecodedPlayer, DecodedReplay};
use crate::stats::{char_from_entity, char_full, iso_of, stamp_of, GameResult, Replay, SidePlayer};
use crate::{now_sec, stats, write_atomic};

pub type LogFn = Box<dyn Fn(&str) + Send + Sync>;
pub type OnChangeFn = Box<dyn Fn(&Value) + Send + Sync>;

/// The open set being accumulated (Python's `self.set` dict).
#[derive(Clone)]
struct OpenSet {
    id: String,
    start_epoch: i64,
    start_iso: String,
    first_match_start_iso: Option<String>,
    matches: Vec<Value>,
    wins_by_name: HashMap<String, i64>,
    /// LOCAL / ONLINE / RANKED, straight from the save. Only LOCAL is a
    /// tournament game; the rest are shown but never reported.
    mode: Option<String>,
    /// Set wins needed (2 = Bo3, 3 = Bo5), from the game's own tourney
    /// settings in the replay; None when tourney mode is off or unknown.
    wins_required: Option<i64>,
}

/// One player's results since this machine started (see
/// `SetMachine::tallies`). A set counts only once it is finalized, and only
/// when it has a unique winner.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tally {
    pub game_wins: u64,
    pub game_losses: u64,
    pub set_wins: u64,
    pub set_losses: u64,
}

impl Tally {
    pub fn add(&mut self, o: &Tally) {
        self.game_wins += o.game_wins;
        self.game_losses += o.game_losses;
        self.set_wins += o.set_wins;
        self.set_losses += o.set_losses;
    }

    pub fn games(&self) -> u64 {
        self.game_wins + self.game_losses
    }
}

/// Why a set was closed. Written to the set file as `closedBy`: the hub trusts
/// an idle timeout less than a set the game or the next pair of players ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Close {
    /// Someone reached the wins the game's own tourney settings ask for.
    Decided,
    /// A new set started on this station.
    NextSet,
    /// Nobody has played for the idle window.
    Idle,
    /// The app closed mid-set; the only close that leaves it incomplete.
    Shutdown,
}

impl Close {
    fn complete(self) -> bool {
        self != Close::Shutdown
    }

    fn name(self) -> &'static str {
        match self {
            Close::Decided => "decided",
            Close::NextSet => "nextSet",
            Close::Idle => "idle",
            Close::Shutdown => "shutdown",
        }
    }
}

/// Everything `record_game` changes, captured before a game recorded without
/// its replay so a late replay can re-record it properly (see
/// `StatsProducer::backfill`).
#[derive(Clone)]
struct MachineState {
    set: Option<OpenSet>,
    /// Finished sets at the time: recording the game may close one, and
    /// recording it again would list that set twice.
    history_len: usize,
    tallies: HashMap<String, Tally>,
    games_recorded: u64,
    last_game_at: Option<std::time::Instant>,
    last_game_at_wall: Option<i64>,
}

pub struct SetMachine {
    out: PathBuf,
    sets_dir: PathBuf,
    log: LogFn,
    on_change: Option<OnChangeFn>,
    set: Option<OpenSet>,
    history: Vec<Value>,
    /// When the last game was recorded, for `idle_check`'s elapsed-time math
    /// only - a `std::time::Instant`, not a wall-clock epoch, so an NTP step
    /// or a manual clock change mid-set can't corrupt the idle timer (a
    /// forward jump would otherwise falsely finalize an open set early; a
    /// backward jump would make the delta negative and idle would never
    /// fire at all). Nothing here is ever written to an output file, so
    /// there's no wall-clock meaning to preserve.
    last_game_at: Option<std::time::Instant>,
    /// Wall-clock companion of `last_game_at`, set at the same moment (see
    /// `record_game`). Unlike `last_game_at` this IS meaningful across a
    /// restart, and exists solely so the journal has something to reconstitute
    /// `last_game_at` from - an `Instant` from a previous process is garbage,
    /// but "this many wall-clock seconds have passed" survives the restart
    /// intact and can rebuild an equivalent `Instant` on the other side.
    last_game_at_wall: Option<i64>,
    /// Games recorded by this machine instance (not games resumed from a
    /// journal). The engine adds it into its session total when a settings
    /// save rebuilds the producer, so a stream overlay's count survives that.
    games_recorded: u64,
    /// Per-tag win/loss record of everything recorded by this instance.
    tallies: HashMap<String, Tally>,
    /// How many replays each player name has appeared in. The local account
    /// is in every one, opponents rotate - used to tell the two apart in a
    /// mirror matchup (see `players`).
    replay_names: HashMap<String, u32>,
}

impl SetMachine {
    pub fn new(out_dir: &Path, log: LogFn, on_change: Option<OnChangeFn>) -> std::io::Result<Self> {
        let sets_dir = out_dir.join("sets");
        std::fs::create_dir_all(&sets_dir)?;
        Ok(Self {
            out: out_dir.to_path_buf(),
            sets_dir,
            log,
            on_change,
            set: None,
            history: Vec::new(),
            last_game_at: None,
            last_game_at_wall: None,
            games_recorded: 0,
            tallies: HashMap::new(),
            replay_names: HashMap::new(),
        })
    }

    /// Finished sets, oldest first, as `snapshot` lists them.
    pub fn history(&self) -> &[Value] {
        &self.history
    }

    /// Carry on from an earlier machine's finished sets (a settings save
    /// replaces the producer; the sets it finished still happened).
    pub fn seed_history(&mut self, mut earlier: Vec<Value>) {
        earlier.append(&mut self.history);
        self.history = earlier;
    }

    pub fn tallies(&self) -> &HashMap<String, Tally> {
        &self.tallies
    }

    pub fn games_recorded(&self) -> u64 {
        self.games_recorded
    }

    fn save_state(&self) -> MachineState {
        MachineState {
            set: self.set.clone(),
            history_len: self.history.len(),
            tallies: self.tallies.clone(),
            games_recorded: self.games_recorded,
            last_game_at: self.last_game_at,
            last_game_at_wall: self.last_game_at_wall,
        }
    }

    fn restore_state(&mut self, st: MachineState) {
        self.set = st.set;
        self.history.truncate(st.history_len);
        self.tallies = st.tallies;
        self.games_recorded = st.games_recorded;
        self.last_game_at = st.last_game_at;
        self.last_game_at_wall = st.last_game_at_wall;
    }

    /// Which open set, and how many games in: equal before and after means
    /// nothing has been recorded or finalized in between.
    fn open_set_marker(&self) -> Option<(String, usize)> {
        self.set.as_ref().map(|s| (s.id.clone(), s.matches.len()))
    }

    /// One row per side of the set: the latest player seen in each slot, with
    /// their wins so far. Built from every game, not just the last one, so a
    /// last game recorded without an opponent can't drop that opponent (and
    /// hand the set to whoever is left); keyed by slot so a tag edited
    /// mid-set (`pin_slots` carries its wins over) counts once.
    fn standings(s: &OpenSet) -> Vec<Value> {
        let mut by_slot: Vec<(i64, Value)> = Vec::new();
        for m in &s.matches {
            for p in m["players"].as_array().into_iter().flatten() {
                let slot = p["slot"].as_i64().unwrap_or(i64::MAX);
                let name = p["name"].as_str().unwrap_or_default();
                let row = json!({
                    "slot": p["slot"], "name": p["name"], "character": p["character"],
                    "wins": s.wins_by_name.get(name).copied().unwrap_or(0),
                });
                match by_slot.iter_mut().find(|(sl, _)| *sl == slot) {
                    Some(e) => e.1 = row,
                    None => by_slot.push((slot, row)),
                }
            }
        }
        by_slot.sort_by_key(|(sl, _)| *sl);
        by_slot.into_iter().map(|(_, r)| r).collect()
    }

    fn summ(s: &OpenSet, complete: bool) -> Value {
        let mut players: Vec<Value> = Self::standings(s)
            .iter()
            .map(|p| {
                json!({
                    "tag": p["name"], "char": p["character"],
                    "wins": p["wins"], "slot": p["slot"],
                })
            })
            .collect();
        players.sort_by_key(|p| p["slot"].as_i64().unwrap_or(i64::MAX));
        let top = players
            .iter()
            .filter_map(|p| p["wins"].as_i64())
            .max()
            .unwrap_or(0);
        let unique = players
            .iter()
            .filter(|p| p["wins"].as_i64() == Some(top))
            .count()
            == 1;
        for p in &mut players {
            let won = p["wins"].as_i64() == Some(top) && top > 0 && unique;
            p["won"] = json!(won);
        }
        json!({
            "startEpoch": s.start_epoch, "complete": complete,
            "mode": s.mode, "games": s.matches.len(), "players": players,
        })
    }

    /// `{history: [...], live: summ|null}` — what the UI renders.
    pub fn snapshot(&self) -> Value {
        let live = match &self.set {
            Some(s) if !s.matches.is_empty() => Self::summ(s, false),
            _ => Value::Null,
        };
        json!({ "history": self.history, "live": live })
    }

    fn emit(&self) {
        if let Some(cb) = &self.on_change {
            cb(&self.snapshot());
        }
    }

    /// Atomic JSON write (tmp + rename), pretty-printed like the Python's
    /// `indent=2` — external tooling may be tailing these files.
    fn write(&self, name: &Path, obj: &Value) {
        let path = if name.is_absolute() {
            name.to_path_buf()
        } else {
            self.out.join(name)
        };
        let body = serde_json::to_string_pretty(obj).unwrap_or_else(|_| "{}".into());
        if write_atomic(&path, &body).is_err() {
            (self.log)(&format!("could not write {}", path.display()));
        }
    }

    pub fn write_current(&self, obj: &Value) {
        self.write(Path::new("current.json"), obj);
    }

    pub fn write_live(&self, obj: &Value) {
        self.write(Path::new("live.json"), obj);
    }

    fn start(&mut self, at: i64) {
        self.set = Some(OpenSet {
            id: stamp_of(at),
            start_epoch: at,
            start_iso: iso_of(at),
            first_match_start_iso: None,
            matches: Vec::new(),
            wins_by_name: HashMap::new(),
            mode: None,
            wins_required: None,
        });
    }

    /// Characters leave here as full names ("Clairen"), never save codes
    /// ("Cla") — the hub's start.gg character lookup, the console, and Discord
    /// all work in full names. `char_full()` is idempotent on names it doesn't
    /// know, so codes and full names compare safely below.
    fn players(
        result: &GameResult,
        replay: Option<&Replay>,
        replay_names: &HashMap<String, u32>,
    ) -> Vec<Value> {
        let mut players: Vec<Value> = result
            .winners
            .iter()
            .map(|k| (k, true))
            .chain(result.losers.iter().map(|k| (k, false)))
            .map(|(k, won)| {
                json!({
                    "name": k.tag, "character": char_full(&k.char_code),
                    "won": won, "stats": k.stats,
                })
            })
            .collect();

        if let Some((rep, d)) = replay.and_then(|r| Some((r, r.decoded.as_ref()?))) {
            if let Some(from_replay) = Self::decoded_players(&players, rep, d) {
                return from_replay;
            }
        }

        // ONLINE: only the local tag came from the save -> opponent from replay.
        if players.len() == 1 {
            if let Some(rep) = replay {
                if rep.players.len() == 2 {
                    let mine = players[0].clone();
                    // The save's tag ("JUGZ!") is not the replay's account
                    // name ("jugeeya"), so a mirror can't be told apart by
                    // character or name: take the side seen in fewer
                    // replays (the local account is in all of them).
                    let seen = |p: &&crate::stats::ReplayPlayer| {
                        replay_names.get(&p.name).copied().unwrap_or(0)
                    };
                    let opp = rep
                        .players
                        .iter()
                        .find(|p| char_full(&p.char_code) != mine["character"])
                        .or_else(|| {
                            rep.players
                                .iter()
                                .filter(|p| p.name.clone() != mine["name"])
                                .min_by_key(seen)
                        });
                    if let Some(opp) = opp {
                        let won = !mine["won"].as_bool().unwrap_or(false);
                        players.push(json!({
                            "name": opp.name, "character": char_full(&opp.char_code),
                            "won": won, "stats": {},
                        }));
                    }
                }
            }
        }

        // Slots from the replay: by name first, then by character, then by
        // position; each replay side can only be claimed once.
        //
        // Character alone can't disambiguate a mirror matchup (both players
        // on the same character): without the claimed-tracking below, two
        // different local players both searching for "whoever in the replay
        // is playing Clairen" would each find the SAME first Clairen entry
        // and end up sharing one slot. Everything derived from slot
        // downstream then treats them as the same side -- in particular
        // derive_games's winner marking, which reads the per-game winner off
        // a slot number, ends up ringing both characters as the winner for
        // a mirror-matchup game (see the operator console's per-game strip).
        // Name is unique per player and tried first for exactly this reason;
        // character is the fallback for whatever name mismatch already made
        // the online-opponent reconstruction above necessary.
        let mut claimed = vec![false; replay.map(|r| r.players.len()).unwrap_or(0)];
        let mut slots: Vec<Option<usize>> = vec![None; players.len()];
        if let Some(rep) = replay {
            // Names for everyone first, so a character fallback can't take
            // a side whose name belongs to another player.
            for (i, pl) in players.iter().enumerate() {
                if let Some(idx) = rep
                    .players
                    .iter()
                    .enumerate()
                    .position(|(idx, rp)| !claimed[idx] && rp.name == pl["name"])
                {
                    claimed[idx] = true;
                    slots[i] = Some(idx);
                }
            }
            for (i, pl) in players.iter().enumerate() {
                if slots[i].is_some() {
                    continue;
                }
                if let Some(idx) = rep.players.iter().enumerate().position(|(idx, rp)| {
                    !claimed[idx] && char_full(&rp.char_code) == pl["character"]
                }) {
                    claimed[idx] = true;
                    slots[i] = Some(idx);
                }
            }
        }
        for (i, pl) in players.iter_mut().enumerate() {
            pl["slot"] = json!(slots[i].unwrap_or(i));
        }
        players
    }

    /// Slots and the opponent from the replay's own record of the game,
    /// which names each side's in-game tag (the save's tags) per slot: no
    /// guessing from file-name order, characters or mirror heuristics. None
    /// when it can't be lined up with the save, and the file name is used.
    fn decoded_players(save_players: &[Value], rep: &Replay, d: &DecodedReplay) -> Option<Vec<Value>> {
        if d.players.len() != 2 {
            return None;
        }
        let mut players = save_players.to_vec();
        let tag_is = |i: usize, name: &str| d.players[i].tag.as_deref() == Some(name);
        match players.len() {
            // LOCAL: both tags are in the save
            2 => {
                let mut used = [false; 2];
                for pl in players.iter_mut() {
                    let name = pl["name"].as_str()?;
                    let i = (0..2).find(|&i| !used[i] && tag_is(i, name))?;
                    used[i] = true;
                    pl["slot"] = json!(d.players[i].slot);
                }
                Some(players)
            }
            // ONLINE (or a local side with no tag): the save names one side
            1 => {
                let name = players[0]["name"].as_str()?.to_string();
                let mine_char = players[0]["character"].as_str().unwrap_or_default().to_string();
                let me = (0..2).find(|&i| tag_is(i, &name)).or_else(|| {
                    let by_char: Vec<usize> = (0..2)
                        .filter(|&i| d.players[i].character.as_deref().map(char_from_entity) == Some(mine_char.clone()))
                        .collect();
                    (by_char.len() == 1).then(|| by_char[0])
                })?;
                let k = 1 - me;
                let opp = &d.players[k];
                let opp_char = opp.character.as_deref().map(char_from_entity)?;
                // Keep the name the file uses for an online opponent (their
                // account name, as every other game of theirs is named);
                // a local side has only its in-game tag.
                let file_name = rep
                    .players
                    .get(k)
                    .filter(|p| rep.players.len() == 2 && char_full(&p.char_code) == opp_char)
                    .map(|p| p.name.clone());
                let opp_name = if d.match_type == 1 {
                    opp.tag.clone().or(file_name)
                } else {
                    file_name
                        .or_else(|| opp.online_name.as_ref().map(|n| n.split_whitespace().collect()))
                        .or_else(|| opp.tag.clone())
                }?;
                players[0]["slot"] = json!(d.players[me].slot);
                let won = !players[0]["won"].as_bool().unwrap_or(false);
                players.push(json!({
                    "name": opp_name, "character": opp_char,
                    "won": won, "stats": {}, "slot": opp.slot,
                }));
                Some(players)
            }
            _ => None,
        }
    }

    /// The other side of the open set, as a player entry for a game the save
    /// only named `mine` in: whoever played the set's most recent game under
    /// another name, credited with the opposite result.
    fn set_opponent(set: &OpenSet, mine: &Value) -> Option<Value> {
        let last = set.matches.last()?;
        let opp = last["players"]
            .as_array()?
            .iter()
            .find(|p| p["name"] != mine["name"])?;
        Some(json!({
            "name": opp["name"], "character": opp["character"],
            "won": !mine["won"].as_bool().unwrap_or(false), "stats": {},
            "slot": opp["slot"],
        }))
    }

    /// Pin each player to the slot they held earlier in the open set.
    ///
    /// A replay's side order is not stable from game to game (a LOCAL replay
    /// is named `Player2(Zet)-Player1(Lar)` one game and `Player1(Lar)-
    /// Player2(Zet)` the next, and its names never match the save's tags), so
    /// a slot taken from it swaps players between games. `derive_games`
    /// reads each game's winner off a slot whose win count ticked up, so a
    /// swap there credits the wrong player and shows characters trading
    /// sides. A name already in the set keeps its slot; a newcomer (a tag
    /// edited mid-set) takes the remaining one and inherits that slot's wins.
    fn pin_slots(set: &mut OpenSet, players: &mut [Value]) {
        let Some(last) = set.matches.last() else { return };
        let prev: Vec<(String, i64)> = last["players"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|p| Some((p["name"].as_str()?.to_string(), p["slot"].as_i64()?)))
                    .collect()
            })
            .unwrap_or_default();
        let slot_of = |name: &str| prev.iter().find(|(n, _)| n == name).map(|(_, s)| *s);
        let mut taken: Vec<i64> = Vec::new();
        let mut fresh: Vec<usize> = Vec::new();
        for (i, p) in players.iter_mut().enumerate() {
            match p["name"].as_str().and_then(slot_of) {
                Some(slot) => {
                    p["slot"] = json!(slot);
                    taken.push(slot);
                }
                None => fresh.push(i),
            }
        }
        let free: Vec<i64> = prev
            .iter()
            .map(|(_, s)| *s)
            .filter(|s| !taken.contains(s))
            .collect();
        // A newcomer must not land on a slot a returning player holds (the
        // set's first game had only the local tag, so nothing is "free").
        for &i in &fresh {
            let slot = players[i]["slot"].as_i64().unwrap_or(0);
            if taken.contains(&slot) {
                let open = (0..).find(|s| !taken.contains(s)).unwrap_or(0);
                players[i]["slot"] = json!(open);
            }
            taken.push(players[i]["slot"].as_i64().unwrap_or(0));
        }
        if fresh.len() == 1 && free.len() == 1 {
            let i = fresh[0];
            players[i]["slot"] = json!(free[0]);
            let old = prev.iter().find(|(_, s)| *s == free[0]).map(|(n, _)| n.clone());
            if let (Some(old), Some(new)) = (old, players[i]["name"].as_str()) {
                let carried = set.wins_by_name.get(&old).copied().unwrap_or(0);
                set.wins_by_name.insert(new.to_string(), carried);
            }
        }
    }

    pub fn record_game(&mut self, result: &GameResult, replay: Option<&Replay>, at: i64) {
        let game_num = replay.map(|r| r.game);
        let end_epoch = replay.map(|r| r.epoch).unwrap_or(at);
        if let Some(rep) = replay {
            for rp in &rep.players {
                *self.replay_names.entry(rp.name.clone()).or_insert(0) += 1;
            }
        }
        let mut players = Self::players(result, replay, &self.replay_names);
        let decoded = replay.and_then(|r| r.decoded.as_ref());
        // The replay's own verdict (the result screen's placings) against the
        // save's per-tag win/loss, which stays the one recorded.
        let replay_agrees = decoded.and_then(|d| d.winner()).map(|w| {
            players
                .iter()
                .any(|p| p["slot"].as_i64() == Some(w.slot) && p["won"].as_bool() == Some(true))
        });
        if replay_agrees == Some(false) {
            let w = decoded.and_then(|d| d.winner());
            (self.log)(&format!(
                "WARNING: the replay says {} ({}) won game {}, the save says {}; keeping the save's result",
                w.and_then(|w| w.tag.clone()).unwrap_or_else(|| "?".into()),
                w.and_then(|w| w.character.clone()).unwrap_or_else(|| "?".into()),
                game_num.map(|g| g.to_string()).unwrap_or_else(|| "?".into()),
                players
                    .iter()
                    .find(|p| p["won"].as_bool() == Some(true))
                    .and_then(|p| p["name"].as_str())
                    .unwrap_or("?"),
            ));
        }
        // A new set starts on a fresh Game 1, or when nobody from the open
        // set is in this game (winner-stays stations don't always restart the
        // game counter, so the next pair would otherwise merge into it).
        let open_has_games = self.set.as_ref().is_some_and(|s| !s.matches.is_empty());
        let no_overlap = open_has_games
            && players.len() == 2
            && self.set.as_ref().and_then(|s| s.matches.last()).is_some_and(|m| {
                let names: Vec<&str> = m["players"]
                    .as_array()
                    .map(|a| a.iter().filter_map(|p| p["name"].as_str()).collect())
                    .unwrap_or_default();
                players
                    .iter()
                    .all(|p| !names.contains(&p["name"].as_str().unwrap_or_default()))
            });
        if open_has_games && (game_num == Some(1) || no_overlap) {
            self.finalize(Close::NextSet);
        }
        if self.set.is_none() {
            self.start(end_epoch);
        }
        let set = self.set.as_mut().expect("just started");
        if !result.mode.is_empty() {
            set.mode = Some(result.mode.clone());
        }
        if let Some(w) = decoded.and_then(|d| d.wins_required) {
            set.wins_required = Some(w);
        }
        // ONLINE/RANKED with no replay (the last game of a set often gets
        // its replay only once the results screen is left, minutes later):
        // the save names only the local tag. The opponent is whoever this set
        // has been against; leaving them out loses the game when the local
        // tag lost (no one to credit) and hands the set to the local tag.
        let mut opponent_inferred = false;
        if players.len() == 1 {
            if let Some(opp) = Self::set_opponent(set, &players[0]) {
                players.push(opp);
                opponent_inferred = true;
            }
        }
        Self::pin_slots(set, &mut players);
        let winner_name = players
            .iter()
            .find(|p| p["won"].as_bool() == Some(true))
            .and_then(|p| p["name"].as_str())
            .map(|s| s.to_string());
        if let Some(w) = &winner_name {
            *set.wins_by_name.entry(w.clone()).or_insert(0) += 1;
        }

        let match_players: Vec<Value> = players
            .iter()
            .map(|p| {
                let name = p["name"].as_str().unwrap_or_default();
                // `won` is the save's own per-tag verdict for this game - the
                // hub reads the game's winner from it rather than inferring
                // it from running win counts (which a mid-set tag edit or a
                // slot change can throw off).
                let mut row = json!({
                    "slot": p["slot"], "name": p["name"], "character": p["character"],
                    "wins": set.wins_by_name.get(name).copied().unwrap_or(0),
                    "won": p["won"].as_bool().unwrap_or(false),
                });
                // row.update(p['stats']) — per-match stats merge in flat.
                if let (Some(obj), Some(st)) = (row.as_object_mut(), p["stats"].as_object()) {
                    for (k, v) in st {
                        obj.insert(k.clone(), v.clone());
                    }
                }
                row
            })
            .collect();

        // The save says nothing about when a game began; its replay does.
        let header = replay.and_then(|r| r.header.as_ref());
        let duration = header.map(|h| h.duration_s.round() as i64);
        let start_epoch = duration.map(|d| end_epoch - d);
        let mut record = json!({
            "index": set.matches.len() + 1,
            "startTime": start_epoch.map(iso_of), "startEpoch": start_epoch,
            "endTime": iso_of(end_epoch), "endEpoch": end_epoch, "durationSeconds": duration,
            "stage": header.and_then(|h| h.stage.as_deref()),
            "playerCount": match_players.len(), "gameNumber": game_num,
            "mode": result.mode, "players": match_players,
        });
        if opponent_inferred {
            record["opponentInferred"] = json!(true);
        }
        if let Some(agrees) = replay_agrees {
            record["replayAgrees"] = json!(agrees);
        }
        if decoded.is_some_and(|d| d.protocol == LIVE_SOURCE) {
            record["liveRead"] = json!(true);
        }
        if set.first_match_start_iso.is_none() {
            set.first_match_start_iso = Some(iso_of(start_epoch.unwrap_or(end_epoch)));
        }
        set.matches.push(record);
        self.games_recorded += 1;
        // Straight from the save's per-tag win/loss: a loss counts even when
        // nobody is known to have won it (an opponent-less ONLINE game).
        for p in &players {
            let Some(name) = p["name"].as_str() else { continue };
            let t = self.tallies.entry(name.to_string()).or_default();
            if p["won"].as_bool() == Some(true) {
                t.game_wins += 1;
            } else {
                t.game_losses += 1;
            }
        }
        self.last_game_at = Some(std::time::Instant::now());
        self.last_game_at_wall = Some(now_sec());

        let set = self.set.as_ref().unwrap();
        let standings = Self::standings(set);
        self.write_live(&json!({
            "setId": set.id, "complete": false, "winsRequired": set.wins_required,
            "mode": set.mode, "matchCount": set.matches.len(),
            "players": standings, "matches": set.matches,
        }));
        self.write_current(&json!({
            "state": "set_open", "epoch": end_epoch, "setId": set.id,
            "matchCount": set.matches.len(),
        }));
        let vs = standings
            .iter()
            .map(|p| {
                format!(
                    "{}({})",
                    p["name"].as_str().unwrap_or("?"),
                    p["character"].as_str().unwrap_or("?")
                )
            })
            .collect::<Vec<_>>()
            .join(" vs ");
        let scores = standings
            .iter()
            .map(|p| format!("{} {}", p["name"].as_str().unwrap_or("?"), p["wins"]))
            .collect::<Vec<_>>()
            .join(" ");
        (self.log)(&format!(
            "game {} | {} -> {} wins [{}]",
            game_num
                .map(|g| g.to_string())
                .unwrap_or_else(|| "?".into()),
            vs,
            winner_name.as_deref().unwrap_or("?"),
            scores
        ));
        self.emit();
        // The set is over: the game says so (tourney mode, a side reached
        // the wins required), or a side has reached the wins required that
        // an earlier game's replay gave — the last game of a set often has
        // no replay yet when it is recorded. Close it now rather than on the
        // idle timeout.
        let decided = decoded
            .and_then(|d| d.set_winner())
            .and_then(|w| w.tag.clone())
            .or_else(|| {
                let set = self.set.as_ref()?;
                let need = set.wins_required.filter(|w| *w > 0)?;
                let standings = Self::standings(set);
                let mut at_need = standings.iter().filter(|p| p["wins"].as_i64().is_some_and(|w| w >= need));
                match (at_need.next(), at_need.next()) {
                    (Some(p), None) => p["name"].as_str().map(str::to_string),
                    _ => None,
                }
            });
        if let Some(w) = decided {
            let format = self
                .set
                .as_ref()
                .and_then(|s| s.wins_required)
                .map(|n| format!("bo{}", 2 * n - 1))
                .unwrap_or_default();
            (self.log)(&format!("set decided: {w} took it ({format})"));
            self.finalize(Close::Decided);
        }
    }

    pub fn finalize(&mut self, by: Close) {
        let Some(set) = self.set.take() else { return };
        let Some(last) = set.matches.last() else { return };
        let complete = by.complete();
        // The set ended when its last game did, not when that was noticed: a
        // set closed by the next one starting is only noticed a whole game
        // later, and an idle one minutes later.
        let at = last["endEpoch"].as_i64().unwrap_or_else(now_sec);
        let standings = Self::standings(&set);
        // Only a UNIQUE top score names a winner — same rule as `summ`. An
        // idle timeout can finalize a set at 1-1, and `max_by_key` on a tie
        // would arbitrarily crown whoever sorts last; the hub then offers
        // that player to the operator as a high-confidence pre-selected
        // winner for a set nobody won.
        let top = standings
            .iter()
            .filter_map(|p| p["wins"].as_i64())
            .max()
            .unwrap_or(i64::MIN);
        let tied = standings
            .iter()
            .filter(|p| p["wins"].as_i64() == Some(top))
            .count();
        let winner = (tied == 1)
            .then(|| {
                standings
                    .iter()
                    .find(|p| p["wins"].as_i64() == Some(top))
                    .cloned()
            })
            .flatten();
        if let Some(w) = &winner {
            for p in &standings {
                let Some(name) = p["name"].as_str() else { continue };
                let t = self.tallies.entry(name.to_string()).or_default();
                if p["name"] == w["name"] {
                    t.set_wins += 1;
                } else {
                    t.set_losses += 1;
                }
            }
        }
        let report = json!({
            "setId": set.id, "complete": complete, "closedBy": by.name(),
            "startTime": set.start_iso, "startEpoch": set.start_epoch,
            "firstMatchStartTime": set.first_match_start_iso,
            "endTime": iso_of(at), "endEpoch": at,
            "durationSeconds": if set.start_epoch != 0 { json!(at - set.start_epoch) } else { Value::Null },
            "winsRequired": set.wins_required, "mode": set.mode,
            "matchCount": set.matches.len(),
            "winnerSlot": winner.as_ref().map(|w| w["slot"].clone()).unwrap_or(Value::Null),
            "winnerName": winner.as_ref().map(|w| w["name"].clone()).unwrap_or(Value::Null),
            "winnerCharacter": winner.as_ref().map(|w| w["character"].clone()).unwrap_or(Value::Null),
            "players": standings, "matches": set.matches, "source": "stats-diff",
        });
        let fname = format!(
            "set_{}{}.json",
            set.id,
            if complete { "" } else { "_interrupted" }
        );
        self.write(&self.sets_dir.join(&fname), &report);
        (self.log)(&format!(
            "finalized {}: {} wins {} ({} games, complete={})",
            fname,
            winner
                .as_ref()
                .and_then(|w| w["name"].as_str())
                .unwrap_or("?"),
            standings
                .iter()
                .map(|s| s["wins"].to_string())
                .collect::<Vec<_>>()
                .join("-"),
            set.matches.len(),
            complete
        ));
        self.history.push(Self::summ(&set, complete));
        self.write_current(&json!({"state": "idle", "epoch": now_sec()}));
        self.write_live(&json!({"complete": true}));
        // The set is durable in sets/*.json now; the journal only ever
        // existed to survive a crash before that happened. Remove it so a
        // stale copy can't be resumed on a later restart (requirement: a
        // finalized set's journal must not be resurrectable).
        self.remove_journal();
        self.emit();
    }

    pub fn idle_check(&mut self, idle_s: f64) {
        // Monotonic elapsed time, not a wall-clock delta - see the comment
        // on `last_game_at`.
        let idle_elapsed = self
            .last_game_at
            .is_some_and(|t| t.elapsed().as_secs_f64() > idle_s);
        if self.set.is_some() && idle_elapsed {
            (self.log)("idle timeout - finalizing open set");
            self.finalize(Close::Idle);
        }
    }

    /// True while a set is open with at least one game in it.
    pub fn has_open_set(&self) -> bool {
        self.set.as_ref().is_some_and(|s| !s.matches.is_empty())
    }

    fn journal_path(&self) -> PathBuf {
        self.out.join(JOURNAL_FILE)
    }

    /// Delete the journal file, if any. Used once a set is durable on disk
    /// (`finalize`) and defensively whenever there's nothing left worth
    /// journaling. Never errors on a missing file - that's the common case.
    fn remove_journal(&self) {
        let _ = std::fs::remove_file(self.journal_path());
    }

    /// Persist the open set (plus whatever `pending` JSON the caller already
    /// has, if any - only `StatsProducer` knows about pending games) so a
    /// crash or restart can resume it. Uses the same atomic tmp+rename as
    /// every other output file here (`write`), so a crash mid-write can't
    /// leave a corrupt journal on disk. If there's nothing open and nothing
    /// pending, the journal is removed instead of writing an empty one.
    fn write_journal(&self, pending: Option<&Value>) {
        match &self.set {
            Some(set) => {
                let journal = json!({
                    "savedAtWall": now_sec(),
                    "openSet": open_set_to_json(set, self.last_game_at_wall),
                    "pending": pending,
                });
                self.write(Path::new(JOURNAL_FILE), &journal);
            }
            None => match pending {
                Some(p) => {
                    // No open set, but a game is still waiting on its replay
                    // (e.g. right after a graceful shutdown raced the replay
                    // showing up) - keep the journal so that isn't lost either.
                    let journal = json!({
                        "savedAtWall": now_sec(),
                        "openSet": Value::Null,
                        "pending": p,
                    });
                    self.write(Path::new(JOURNAL_FILE), &journal);
                }
                None => self.remove_journal(),
            },
        }
    }

    /// Look for a journal left by a previous run and either resume it or,
    /// if it's too stale to plausibly be the same set, finalize it as a
    /// completed set (the games really happened) and log which happened. A
    /// missing, corrupt, or unparseable journal never prevents startup: it
    /// just leaves nothing to resume, same as a fresh install.
    fn resume_journal(&mut self, idle_s: f64) -> JournalResume {
        let none = JournalResume { pending: None };
        let path = self.journal_path();
        let Ok(text) = std::fs::read_to_string(&path) else {
            return none;
        };
        let parsed: Value = match serde_json::from_str(&text) {
            Ok(v) => v,
            Err(e) => {
                (self.log)(&format!(
                    "journal at {} is corrupt ({e}), ignoring it and starting clean",
                    path.display()
                ));
                let _ = std::fs::remove_file(&path);
                return none;
            }
        };
        let Some(saved_at_wall) = parsed["savedAtWall"].as_i64() else {
            (self.log)(&format!(
                "journal at {} is missing its timestamp, ignoring it and starting clean",
                path.display()
            ));
            let _ = std::fs::remove_file(&path);
            return none;
        };

        let now_wall = now_sec();
        let elapsed = (now_wall - saved_at_wall).max(0);
        // `idle_s` is already this app's own definition of "this set is
        // over" (see config.rs's `idle` field doc), so it doubles as the
        // staleness bound here rather than inventing a second timeout. A
        // journal older than that can't plausibly still be the set in
        // progress - resuming it anyway would glue whatever games are
        // played next onto a set that, by the app's own idle rule, already
        // ended (possibly hours ago). A journal within the bound plausibly
        // is still the same set, so it's resumed instead of dropped.
        let stale = (elapsed as f64) > idle_s;

        let open_set_val = parsed.get("openSet").filter(|v| !v.is_null());
        let pending_val = parsed.get("pending").filter(|v| !v.is_null()).cloned();

        if stale {
            let mut finalized_games = 0;
            match open_set_val.map(open_set_from_json) {
                Some(Some((set, _))) if !set.matches.is_empty() => {
                    finalized_games = set.matches.len();
                    self.set = Some(set);
                    // The games in it genuinely happened; only "is this
                    // still the live set" is in question, so they're
                    // finalized as a completed set rather than discarded.
                    // `finalize` also removes the journal file.
                    self.finalize(Close::Idle);
                }
                Some(None) => {
                    (self.log)("stale journal's open-set data was corrupt, discarding it");
                    self.remove_journal();
                }
                _ => self.remove_journal(),
            }
            (self.log)(&format!(
                "journal at {} is {elapsed}s old (idle bound {idle_s}s): {}",
                path.display(),
                if finalized_games > 0 {
                    format!("finalized {finalized_games} recovered game(s) as a completed set")
                } else {
                    "nothing worth recovering, discarded".to_string()
                }
            ));
            // A stale pending game is dropped along with the rest of the
            // journal: PENDING_TIMEOUT_S (90s) is already far shorter than
            // the idle bound used above (420s default), so any pending game
            // old enough to show up in a stale journal has already long
            // since passed its own timeout anyway.
            return JournalResume { pending: None };
        }

        let mut resumed_games = 0;
        if let Some(osv) = open_set_val {
            match open_set_from_json(osv) {
                Some((set, last_wall)) => {
                    resumed_games = set.matches.len();
                    let wall = last_wall.unwrap_or(saved_at_wall);
                    let elapsed_since = (now_wall - wall).max(0) as u64;
                    // Reconstitute the monotonic idle timer from the
                    // wall-clock gap since the last game: `Instant`s from
                    // the previous process are meaningless here, but "how
                    // long ago" survives the restart via wall clock (same
                    // trick `pending_game_from_json` uses for a pending
                    // game's `detected_at` below).
                    self.last_game_at = Some(
                        std::time::Instant::now()
                            .checked_sub(std::time::Duration::from_secs(elapsed_since))
                            .unwrap_or_else(std::time::Instant::now),
                    );
                    self.last_game_at_wall = Some(wall);
                    self.set = Some(set);
                }
                None => (self.log)("resumed journal's open-set data was corrupt, ignoring it"),
            }
        }
        if resumed_games > 0 || pending_val.is_some() {
            (self.log)(&format!(
                "resumed journal ({elapsed}s old): {resumed_games} game(s) in the open set{}",
                if pending_val.is_some() {
                    " plus a pending game"
                } else {
                    ""
                }
            ));
        }
        JournalResume {
            pending: pending_val,
        }
    }
}

/// A game whose save-diff has already been detected but which cannot be
/// recorded yet because its replay isn't on disk (see the race documented on
/// `poll()`). Held until the replay shows up or `PENDING_TIMEOUT_S` elapses.
struct PendingGame {
    result: GameResult,
    /// The (wall-clock) epoch the game was detected at - used both as the
    /// replay-lookup anchor (replay filenames encode real local wall-clock
    /// time, so this has to be real wall-clock time too to compare against
    /// them) and, if nothing else, the timestamp it's eventually recorded
    /// under. Left exactly as wall-clock for both those reasons; see
    /// `detected_at` for the timeout math this used to also be used for.
    at: i64,
    /// Monotonic capture of the same moment, used ONLY by the
    /// `PENDING_TIMEOUT_S` safety-valve check in `resolve_pending`. Kept
    /// separate from `at` rather than replacing it: `at` still has to be a
    /// real wall-clock epoch for replay matching and for the recorded
    /// timestamp above, but the "has this been pending too long" question
    /// must not be corrupted by an NTP step or manual clock change while a
    /// game is in flight (that could force it through early, or never).
    detected_at: std::time::Instant,
}

/// Wires the save/replays to the SetMachine. Call `poll()` each tick.
pub struct StatsProducer {
    save: PathBuf,
    replays: PathBuf,
    idle_s: f64,
    log_armed: bool,
    pub machine: SetMachine,
    mtime: Option<std::time::SystemTime>,
    baseline: Option<HashMap<String, f64>>,
    /// At most one game at a time waiting on its replay to appear on disk.
    pending: Option<PendingGame>,
    /// The latest game recorded without a replay, in case it shows up late.
    unmatched: Option<Unmatched>,
    /// Replay files already used for a game, so the previous game's can't be
    /// taken for the next one's.
    used_replays: HashSet<String>,
    /// Replay schemas, for reading each game's own result out of its replay.
    builds: BuildStore,
    /// Opt-in: results read from the running game (see `live_reader`).
    live: Option<LiveReader>,
}

/// `DecodedReplay::protocol` of a game read live rather than from a replay.
const LIVE_SOURCE: &str = "live";

/// A live-read game as the replay-shaped record `record_game` takes: the
/// same tags, names, characters, winner and set state a decoded replay gives.
fn live_replay(g: &LiveGame) -> Replay {
    let players = g
        .players
        .iter()
        .enumerate()
        .map(|(i, p)| DecodedPlayer {
            slot: p.entity_index.map(|e| e - 1).filter(|s| *s >= 0).unwrap_or(i as i64),
            character: Some(char_full(&p.char_code)),
            tag: Some(p.tag.clone()).filter(|t| !t.is_empty()),
            online_name: Some(p.display_name.clone()).filter(|t| !t.is_empty()),
            rank: Some(if p.won { 0 } else { 1 }),
            won: Some(p.won),
            stocks: None,
            set_wins: Some(p.wins),
            set_history: Vec::new(),
        })
        .collect();
    Replay {
        iso: iso_of(g.at),
        epoch: g.at,
        game: g.players.iter().map(|p| p.games as i64).max().unwrap_or(1),
        players: Vec::new(),
        header: None,
        decoded: Some(DecodedReplay {
            protocol: LIVE_SOURCE.into(),
            game_version: None,
            match_type: if g.online() { 2 } else { 1 },
            finished: true,
            tourney: g.tourney,
            wins_required: if g.tourney == Some(true) { g.wins_required } else { None },
            players,
        }),
    }
}

/// The live game matches the save's result: every tag the save names is in
/// it, with the same result.
fn live_fits(g: &LiveGame, result: &GameResult) -> bool {
    let side = |tag: &str| g.players.iter().find(|p| p.tag == tag).map(|p| p.won);
    let named = result.winners.len() + result.losers.len();
    named > 0
        && result.winners.iter().all(|p| side(&p.tag) == Some(true))
        && result.losers.iter().all(|p| side(&p.tag) == Some(false))
}

/// A game `PENDING_TIMEOUT_S` forced through with no replay. The last game
/// of a set routinely gets its replay only once the results screen is left
/// (measured: 58s and 1m59s late), or never.
struct Unmatched {
    result: GameResult,
    at: i64,
    before: MachineState,
    /// `open_set_marker()` right after it was recorded.
    after: (String, usize),
    since: std::time::Instant,
}

impl StatsProducer {
    /// The save writes a game's stats, then its replay file becomes visible
    /// on disk anywhere from a few seconds to ~15s later (measured: every
    /// .rpl's mtime lands 9-16s after the timestamp encoded in its own
    /// filename). This window has to comfortably cover that lag on both
    /// sides, since detection time and replay time can each drift a little.
    pub const REPLAY_WINDOW_S: i64 = 45;

    /// Safety valve for `pending`: if a replay still hasn't shown up after
    /// this long, stop waiting and record the game without one (today's old
    /// behaviour) rather than holding it — and the data it protects —
    /// forever.
    pub const PENDING_TIMEOUT_S: i64 = 90;

    /// How long a game recorded without a replay keeps looking for a late one.
    pub const BACKFILL_S: u64 = 600;

    pub fn new(
        save_path: &Path,
        replays_dir: &Path,
        out_dir: &Path,
        idle_s: f64,
        log: LogFn,
        on_change: Option<OnChangeFn>,
    ) -> std::io::Result<Self> {
        let mut machine = SetMachine::new(out_dir, log, on_change)?;
        // Recover (or finalize) whatever a previous run left journaled
        // before anything else touches `machine` - see `resume_journal` for
        // the staleness rule and `set_machine`'s module doc for why this
        // exists at all.
        let resume = machine.resume_journal(idle_s);
        let pending = resume.pending.as_ref().and_then(|v| {
            let p = pending_game_from_json(v, now_sec());
            if p.is_none() {
                (machine.log)("resumed journal's pending-game data was corrupt, ignoring it");
            }
            p
        });
        let mut p = Self {
            save: save_path.to_path_buf(),
            replays: replays_dir.to_path_buf(),
            idle_s,
            log_armed: false,
            machine,
            mtime: None,
            baseline: None,
            pending,
            unmatched: None,
            used_replays: HashSet::new(),
            builds: BuildStore::new(Some(out_dir.join("replay-builds")), true),
            live: None,
        };
        p.baseline = p.read();
        if let Some(base) = &p.baseline {
            p.machine
                .write_current(&json!({"state": "idle", "epoch": now_sec()}));
            (p.machine.log)(&format!(
                "stats source armed | tags: {}",
                crate::save::tag_names(base).join(", ")
            ));
            p.log_armed = true;
        } else {
            (p.machine.log)(&format!(
                "WARNING: could not read save at {}",
                p.save.display()
            ));
        }
        Ok(p)
    }

    /// Start reading results from the running game (opt-in). Each game the
    /// save reports is then recorded as soon as its live result is in,
    /// instead of waiting for its replay.
    pub fn start_live_reader(&mut self, log: LiveLog) {
        self.live = Some(LiveReader::start(log));
    }

    /// A reader fed by hand (tests).
    pub fn set_live_reader(&mut self, r: LiveReader) {
        self.live = Some(r);
    }

    /// The game in progress (or just ended), when the live reader is on.
    pub fn live_stats(&self) -> Option<crate::live_reader::LiveStats> {
        self.live.as_ref().and_then(|l| l.stats())
    }

    pub fn live_status(&self) -> Option<String> {
        self.live.as_ref().map(|l| l.status())
    }

    /// True once the save has been read successfully at least once.
    pub fn armed(&self) -> bool {
        self.baseline.is_some()
    }

    fn read(&self) -> Option<HashMap<String, f64>> {
        let bytes = std::fs::read(&self.save).ok()?;
        crate::save::parse_stats(&bytes).ok()
    }

    /// The unused replay closest to `epoch` within the window, with its file
    /// name.
    fn replay_near(&self, epoch: i64) -> Option<(Replay, String)> {
        std::fs::read_dir(&self.replays)
            .ok()?
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let replay = stats::parse_replay_name(&name)?;
                Some((replay, name))
            })
            .filter(|(r, name)| {
                (r.epoch - epoch).abs() <= Self::REPLAY_WINDOW_S && !self.used_replays.contains(name)
            })
            .min_by_key(|(r, _)| (r.epoch - epoch).abs())
    }

    /// Read the replay's own record of the game into `rep`. Err only when
    /// the file looks like it is still being written (truncated and fresh),
    /// so the caller can wait a poll; any other failure records without it.
    fn decode_into(&self, rep: &mut Replay, name: &str) -> Result<(), ()> {
        let path = self.replays.join(name);
        let data = std::fs::read(&path).unwrap_or_default();
        rep.header = read_header(&data);
        // a real replay's header, cut short: the game is still writing it
        let partial = data.len() >= 12 && data[8..12] == 0x52504C02u32.to_le_bytes();
        match self.builds.decode(&data) {
            Ok(d) => {
                (self.machine.log)(&format!(
                    "replay read: {}{}",
                    d.players
                        .iter()
                        .map(|p| format!(
                            "{}({}){}",
                            p.tag.as_deref().unwrap_or("?"),
                            p.character.as_deref().unwrap_or("?"),
                            if p.rank == Some(0) { "*" } else { "" }
                        ))
                        .collect::<Vec<_>>()
                        .join(" vs "),
                    d.format().map(|f| format!(" [{f}]")).unwrap_or_default()
                ));
                rep.decoded = Some(d);
                Ok(())
            }
            Err(DecodeError::Fail(m)) if partial && m.contains("truncated") && Self::fresh(&path) => Err(()),
            Err(e) => {
                (self.machine.log)(&format!("could not read {name}: {e}"));
                Ok(())
            }
        }
    }

    fn fresh(path: &Path) -> bool {
        std::fs::metadata(path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age < std::time::Duration::from_secs(15))
    }

    /// Try to record `pending` right now: with its replay if one has shown up
    /// on disk, or — only when `force` — without one. Returns whether it was
    /// recorded (i.e. whether the caller can stop holding it).
    fn try_record_pending(&mut self, pending: &PendingGame, force: bool) -> bool {
        // The live result (both players, winner, set state) is in the moment
        // the game ends, ~3 s before the save; no need to wait for a replay.
        let live = self
            .live
            .as_ref()
            .and_then(|l| l.take_near(pending.at, Self::REPLAY_WINDOW_S, |g| live_fits(g, &pending.result)));
        if let Some(g) = live {
            self.machine.record_game(&pending.result, Some(&live_replay(&g)), pending.at);
            return true;
        }
        if let Some((mut replay, name)) = self.replay_near(pending.at) {
            if self.decode_into(&mut replay, &name).is_err() && !force {
                return false; // still being written; next poll
            }
            self.machine
                .record_game(&pending.result, Some(&replay), pending.at);
            self.used_replays.insert(name);
            return true;
        }
        if force {
            (self.machine.log)(&format!(
                "no replay matched game at {} within {}s, recording without opponent/GameN (unmatched)",
                pending.at,
                Self::PENDING_TIMEOUT_S
            ));
            let before = self.machine.save_state();
            self.machine.record_game(&pending.result, None, pending.at);
            // A game that closed its set is final: the set file is written
            // and may already be with the hub.
            self.unmatched = self.machine.open_set_marker().map(|after| Unmatched {
                result: pending.result.clone(),
                at: pending.at,
                before,
                after,
                since: std::time::Instant::now(),
            });
            return true;
        }
        false
    }

    /// Resolve the pending game if possible: record it once its replay is on
    /// disk, or force it through unmatched once `PENDING_TIMEOUT_S` has
    /// elapsed (the safety valve — a game is never silently lost). No-op if
    /// nothing is pending or it's still within the wait window.
    fn resolve_pending(&mut self) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        // Monotonic elapsed time, not a wall-clock delta - see the comment
        // on `PendingGame::detected_at`.
        let timed_out = pending.detected_at.elapsed()
            > std::time::Duration::from_secs(Self::PENDING_TIMEOUT_S as u64);
        if self.try_record_pending(&pending, timed_out) {
            self.write_journal();
        } else {
            self.pending = Some(pending); // still waiting
        }
    }

    /// Re-journal the current open set + pending game (if any). Called where
    /// either changes, not every poll.
    fn write_journal(&self) {
        let pending = self.pending.as_ref().map(pending_game_to_json);
        self.machine.write_journal(pending.as_ref());
    }

    /// A replay that lands after its game was forced through unmatched:
    /// roll the machine back to just before that game and record it again
    /// with the replay (opponent, character, GameN — and a Game 1 or a new
    /// opponent splits the set as it should). Only while that game is still
    /// the latest thing that happened; later games or a finalized set mean
    /// it has been built on, so it is left as recorded.
    fn backfill(&mut self) {
        let Some(u) = self.unmatched.take() else { return };
        if u.since.elapsed() > std::time::Duration::from_secs(Self::BACKFILL_S) {
            return;
        }
        let Some((mut replay, name)) = self.replay_near(u.at) else {
            self.unmatched = Some(u);
            return;
        };
        if self.decode_into(&mut replay, &name).is_err() {
            self.unmatched = Some(u);
            return;
        }
        if self.machine.open_set_marker().as_ref() != Some(&u.after) {
            (self.machine.log)(&format!(
                "late replay for game at {} arrived after the set moved on; left as recorded",
                u.at
            ));
            return;
        }
        (self.machine.log)(&format!("late replay for game at {}: re-recorded with it", u.at));
        self.machine.restore_state(u.before);
        self.machine.record_game(&u.result, Some(&replay), u.at);
        self.used_replays.insert(name);
        self.write_journal();
    }

    pub fn poll(&mut self) {
        self.backfill();
        // Resolve a pending game on EVERY poll, including ticks where the
        // save didn't change — the replay we're waiting on can land at any
        // point relative to our poll cadence, not just the tick a new game
        // was detected on.
        self.resolve_pending();

        // Never idle-finalize while a game is pending: the open set is
        // missing its most recent game until the pending one lands, so
        // finalizing now would close the set moments early and split what
        // should be one set into two.
        if self.pending.is_none() {
            self.machine.idle_check(self.idle_s); // removes the journal itself
        }

        let Ok(meta) = std::fs::metadata(&self.save) else {
            return;
        };
        let Ok(mtime) = meta.modified() else { return };
        if self.mtime == Some(mtime) {
            return;
        }
        // Only remember this mtime once the read succeeds: a mid-write read
        // returns None, and recording the mtime first would make the next
        // poll skip the file as "unchanged" - the game would never be
        // detected, and the next save write would diff two games at once.
        let Some(nxt) = self.read() else { return }; // mid-write; retry next poll
        self.mtime = Some(mtime);
        let Some(baseline) = self.baseline.take() else {
            self.baseline = Some(nxt);
            return;
        };
        let result = stats::to_game_result(stats::diff(&baseline, &nxt));
        // The baseline must advance here regardless of what happens to
        // `result` below — the diff is only computable against consecutive
        // save reads, so this can't be redone once we've moved past it.
        self.baseline = Some(nxt);
        let Some(result) = result else { return }; // non-match write
        let at = now_sec();

        // THE RACE (measured from production data, not theorised): the save
        // flushes a game's stats to disk before that game's replay file
        // becomes visible — a game detected at 15:39:08 had its replay named
        // ...15-39-07... (a second earlier, well inside the window) yet the
        // lookup found nothing, because every .rpl's mtime lands 9-16s after
        // the timestamp encoded in its own filename. Recording immediately
        // with "whatever replay we can find right now" therefore regularly
        // finds nothing — and for an ONLINE/RANKED game (whose opponent is
        // ONLY recoverable from the replay) or set grouping (whose GameN
        // ONLY comes from the replay), that permanently loses the opponent +
        // character, or splits one real set into several one-game "sets".
        // So: never record straight off a diff. Hold it as pending and only
        // call record_game once a replay is actually found, or the
        // PENDING_TIMEOUT_S safety valve fires.
        if let Some(prev) = self.pending.take() {
            // Only one game is pending in practice, but if a second save
            // change lands before the first resolves, flush the older one
            // first (forced, replay or not) so game order is preserved and
            // neither game is silently dropped.
            self.try_record_pending(&prev, true);
        }
        self.pending = Some(PendingGame {
            result,
            at,
            detected_at: std::time::Instant::now(),
        });
        self.write_journal();
        // Try to resolve the fresh pending game immediately in case its
        // replay is already sitting on disk (e.g. after a slow poll tick).
        self.resolve_pending();
    }

    pub fn shutdown(&mut self) {
        self.machine.finalize(Close::Shutdown);
        // `finalize` already removed the journal for the set that just
        // closed; this re-journals anything it doesn't know about - a game
        // still waiting on its replay, which a graceful shutdown does not
        // otherwise wait for.
        self.write_journal();
    }
}

// ---- Journal (crash/restart durability) ------------------------------------
//
// The open set and any pending game are journaled to `open-set.json` in the
// output dir (see `SetMachine::write_journal` / `resume_journal` above)
// whenever either changes, so a crash or restart mid-set resumes instead of
// silently losing every game played so far. Everything below hand-converts
// the private structs above to/from `serde_json::Value`, matching this
// crate's "typed structs only at the edges" design (see the module doc in
// `lib.rs`) rather than deriving Serialize/Deserialize on `GameResult` et al.

const JOURNAL_FILE: &str = "open-set.json";

/// What `resume_journal` found. `StatsProducer::new` uses `pending` to turn
/// it back into a real `PendingGame` (only `StatsProducer` knows about
/// pending games; `SetMachine` doesn't). `resume_journal` logs the resumed
/// or finalized game counts itself, so they don't need to travel any further
/// than that.
struct JournalResume {
    /// Pending-game JSON recovered from a resumed (non-stale) journal, still
    /// undecoded. A stale journal never yields a pending game (see the
    /// comment in `resume_journal`), so this is only ever set alongside a
    /// non-stale result.
    pending: Option<Value>,
}

fn side_player_to_json(p: &SidePlayer) -> Value {
    json!({"tag": p.tag, "charCode": p.char_code, "mode": p.mode, "stats": p.stats})
}

fn side_player_from_json(v: &Value) -> Option<SidePlayer> {
    Some(SidePlayer {
        tag: v["tag"].as_str()?.to_string(),
        char_code: v["charCode"].as_str()?.to_string(),
        mode: v["mode"].as_str()?.to_string(),
        stats: serde_json::from_value::<BTreeMap<String, i64>>(v["stats"].clone()).ok()?,
    })
}

fn game_result_to_json(r: &GameResult) -> Value {
    json!({
        "mode": r.mode,
        "winners": r.winners.iter().map(side_player_to_json).collect::<Vec<_>>(),
        "losers": r.losers.iter().map(side_player_to_json).collect::<Vec<_>>(),
    })
}

fn game_result_from_json(v: &Value) -> Option<GameResult> {
    let mode = v["mode"].as_str()?.to_string();
    let winners = v["winners"]
        .as_array()?
        .iter()
        .map(side_player_from_json)
        .collect::<Option<Vec<_>>>()?;
    let losers = v["losers"]
        .as_array()?
        .iter()
        .map(side_player_from_json)
        .collect::<Option<Vec<_>>>()?;
    Some(GameResult {
        mode,
        winners,
        losers,
    })
}

/// `last_game_at_wall` rides along with the open set's own fields (rather
/// than as a separate top-level journal key) because the two are only ever
/// meaningful together - there's no "last game recorded at" without an open
/// set to have recorded a game into.
fn open_set_to_json(s: &OpenSet, last_game_at_wall: Option<i64>) -> Value {
    json!({
        "id": s.id, "startEpoch": s.start_epoch, "startIso": s.start_iso,
        "firstMatchStartIso": s.first_match_start_iso, "matches": s.matches,
        "winsByName": s.wins_by_name, "mode": s.mode,
        "winsRequired": s.wins_required,
        "lastGameAtWall": last_game_at_wall,
    })
}

fn open_set_from_json(v: &Value) -> Option<(OpenSet, Option<i64>)> {
    let set = OpenSet {
        id: v["id"].as_str()?.to_string(),
        start_epoch: v["startEpoch"].as_i64()?,
        start_iso: v["startIso"].as_str()?.to_string(),
        first_match_start_iso: v["firstMatchStartIso"].as_str().map(|s| s.to_string()),
        matches: v["matches"].as_array()?.clone(),
        wins_by_name: serde_json::from_value(v["winsByName"].clone()).ok()?,
        mode: v["mode"].as_str().map(|s| s.to_string()),
        wins_required: v["winsRequired"].as_i64(),
    };
    Some((set, v["lastGameAtWall"].as_i64()))
}

/// `PendingGame::detected_at` (an `Instant`) is never journaled directly - it
/// has no meaning across a process restart. `at` already captures the same
/// moment in wall-clock form (see the doc comment on `detected_at`), so on
/// resume `detected_at` is rebuilt from `at` alone, the same way
/// `resume_journal` rebuilds `last_game_at` from `last_game_at_wall`.
fn pending_game_to_json(p: &PendingGame) -> Value {
    json!({"result": game_result_to_json(&p.result), "at": p.at})
}

fn pending_game_from_json(v: &Value, now_wall: i64) -> Option<PendingGame> {
    let result = game_result_from_json(&v["result"])?;
    let at = v["at"].as_i64()?;
    let elapsed = (now_wall - at).max(0) as u64;
    let detected_at = std::time::Instant::now()
        .checked_sub(std::time::Duration::from_secs(elapsed))
        .unwrap_or_else(std::time::Instant::now);
    Some(PendingGame {
        result,
        at,
        detected_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stats::{diff, parse_replay_name, to_game_result};
    use std::collections::HashMap as Map;

    type StatRow<'a> = (&'a str, &'a str, &'a str, &'a [(&'a str, f64)]);

    fn snap(rows: &[StatRow]) -> Map<String, f64> {
        let cat: Map<&str, &str> = [
            ("matches", "MatchesByCharacter"),
            ("wins", "WinsByCharacter"),
            ("losses", "LossesByCharacter"),
            ("kos", "KOsByCharacter"),
            ("deaths", "DeathsByCharacter"),
            ("damageDealt", "DamageDealtByCharacter"),
            ("damageTaken", "DamageTakenByCharacter"),
            ("grabSuccesses", "GrabSuccessesByCharacter"),
        ]
        .into_iter()
        .collect();
        let mut flat = Map::new();
        for (tag, ch, mode, stats) in rows {
            for (k, v) in *stats {
                flat.insert(format!("{tag}|{ch}|{mode}|{}", cat[k]), *v);
            }
        }
        flat
    }

    /// The end-to-end shape test from test_rivals_stats.py: two real games ->
    /// one open set -> finalize writes the mod-contract set file.
    #[test]
    fn set_machine_end_to_end() {
        let g1 = snap(&[
            ("KIM", "Zet", "LOCAL", &[("matches", 1.0), ("wins", 1.0)]),
            ("KIM", "Random", "LOCAL", &[("matches", 1.0), ("wins", 1.0)]),
            (
                "JUGZ!",
                "Fle",
                "LOCAL",
                &[("matches", 1.0), ("losses", 1.0)],
            ),
            (
                "JUGZ!",
                "Random",
                "LOCAL",
                &[("matches", 1.0), ("losses", 1.0)],
            ),
        ]);
        let g2 = snap(&[
            (
                "JUGZ!",
                "Gal",
                "LOCAL",
                &[
                    ("matches", 1.0),
                    ("wins", 1.0),
                    ("kos", 3.0),
                    ("damageDealt", 83.0),
                    ("grabSuccesses", 3.0),
                ],
            ),
            (
                "JUGZ!",
                "Random",
                "LOCAL",
                &[("matches", 1.0), ("wins", 1.0)],
            ),
            (
                "KIM",
                "Zet",
                "LOCAL",
                &[
                    ("matches", 1.0),
                    ("losses", 1.0),
                    ("deaths", 3.0),
                    ("damageTaken", 83.0),
                ],
            ),
            (
                "KIM",
                "Random",
                "LOCAL",
                &[("matches", 1.0), ("losses", 1.0)],
            ),
        ]);
        let r1 = to_game_result(diff(&Map::new(), &g1)).unwrap();
        let r2 = to_game_result(diff(&Map::new(), &g2)).unwrap();
        let rep1 = parse_replay_name("2026-07-23_19-52-44-606-Player1(Fle)-Player2(Zet)-Game1.rpl")
            .unwrap();
        let rep2 = parse_replay_name("2026-07-23_19-56-58-454-Player1(Gal)-Player2(Zet)-Game2.rpl")
            .unwrap();

        let dir = std::env::temp_dir().join(format!("statstest_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut m = SetMachine::new(&dir, Box::new(|_| {}), None).unwrap();
        m.record_game(&r1, Some(&rep1), rep1.epoch);
        m.record_game(&r2, Some(&rep2), rep2.epoch);

        // both games in ONE open set
        assert!(m.has_open_set());
        let matches = &m.set.as_ref().unwrap().matches;
        assert_eq!(matches.len(), 2);

        // slots from replay: JUGZ!(Gal)->0, KIM(Zet)->1; cumulative wins 1-1;
        // per-match stats merged into the record
        let g2rec = &matches[1];
        let players = g2rec["players"].as_array().unwrap();
        let jz = players.iter().find(|p| p["name"] == "JUGZ!").unwrap();
        let km = players.iter().find(|p| p["name"] == "KIM").unwrap();
        assert_eq!(
            (jz["slot"].as_i64(), km["slot"].as_i64()),
            (Some(0), Some(1))
        );
        assert_eq!(
            (jz["wins"].as_i64(), km["wins"].as_i64()),
            (Some(1), Some(1))
        );
        assert_eq!(jz["kos"].as_i64(), Some(3));
        assert_eq!(jz["damageDealt"].as_i64(), Some(83));

        // full names, not save codes
        assert_eq!(jz["character"], "Galvan");
        assert_eq!(km["character"], "Zetterburn");

        m.finalize(Close::NextSet);
        let files: Vec<_> = std::fs::read_dir(dir.join("sets"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(files.len(), 1);
        assert!(files[0].starts_with("set_") && files[0].ends_with(".json"));

        let saved: Value = serde_json::from_str(
            &std::fs::read_to_string(dir.join("sets").join(&files[0])).unwrap(),
        )
        .unwrap();
        for k in [
            "setId",
            "complete",
            "startEpoch",
            "endEpoch",
            "winsRequired",
            "matchCount",
            "winnerSlot",
            "winnerName",
            "winnerCharacter",
            "players",
            "matches",
        ] {
            assert!(saved.get(k).is_some(), "set file missing {k}");
        }
        assert_eq!(saved["matchCount"].as_i64(), Some(2));
        assert_eq!(saved["mode"], "LOCAL");

        let live: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("live.json")).unwrap()).unwrap();
        assert_eq!(live["complete"], true);
        let current: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("current.json")).unwrap())
                .unwrap();
        assert_eq!(current["state"], "idle");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A fresh Game1 while a set is open finalizes the previous set first.
    #[test]
    fn game1_reset_bounds_the_set() {
        let g1 = snap(&[
            ("A", "Cla", "LOCAL", &[("wins", 1.0)]),
            ("B", "Kra", "LOCAL", &[("losses", 1.0)]),
        ]);
        let r = to_game_result(diff(&Map::new(), &g1)).unwrap();
        let rep_a = parse_replay_name("2026-07-23_19-00-00-000-A(Cla)-B(Kra)-Game1.rpl").unwrap();
        let rep_b = parse_replay_name("2026-07-23_20-00-00-000-A(Cla)-B(Kra)-Game1.rpl").unwrap();

        let dir = std::env::temp_dir().join(format!("statstest2_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut m = SetMachine::new(&dir, Box::new(|_| {}), None).unwrap();
        m.record_game(&r, Some(&rep_a), rep_a.epoch);
        m.record_game(&r, Some(&rep_b), rep_b.epoch); // fresh Game1
        assert!(m.has_open_set());
        assert_eq!(m.set.as_ref().unwrap().matches.len(), 1); // new set has just the new game
        let files = std::fs::read_dir(dir.join("sets")).unwrap().count();
        assert_eq!(files, 1); // previous set finalized to disk
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The snapshot marks winners only when the top score is unique.
    #[test]
    fn snapshot_won_flags() {
        let g1 = snap(&[
            ("A", "Cla", "LOCAL", &[("wins", 1.0)]),
            ("B", "Kra", "LOCAL", &[("losses", 1.0)]),
        ]);
        let r = to_game_result(diff(&Map::new(), &g1)).unwrap();
        let rep = parse_replay_name("2026-07-23_19-00-00-000-A(Cla)-B(Kra)-Game1.rpl").unwrap();
        let dir = std::env::temp_dir().join(format!("statstest3_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut m = SetMachine::new(&dir, Box::new(|_| {}), None).unwrap();
        m.record_game(&r, Some(&rep), rep.epoch);
        let snap = m.snapshot();
        let live = &snap["live"];
        assert_eq!(live["complete"], false);
        assert_eq!(live["mode"], "LOCAL");
        let players = live["players"].as_array().unwrap();
        let a = players.iter().find(|p| p["tag"] == "A").unwrap();
        let b = players.iter().find(|p| p["tag"] == "B").unwrap();
        assert_eq!(a["won"], true);
        assert_eq!(b["won"], false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A `StatsProducer` rooted at a fresh temp dir, pointed at a save path
    /// that doesn't exist. That's fine for the pending-replay tests below:
    /// they drive `pending` and `poll()` directly rather than through a real
    /// save-file diff, so `poll()` only ever gets as far as resolving/timing
    /// out the pending game before `std::fs::metadata` on the missing save
    /// bails it out early.
    fn producer(dir: &Path, replays: &Path, idle_s: f64) -> StatsProducer {
        StatsProducer::new(
            &dir.join("missing.sav"),
            replays,
            &dir.join("out"),
            idle_s,
            Box::new(|_| {}),
            None,
        )
        .unwrap()
    }

    /// A replay filename timestamped at (approximately) "now", in the local
    /// wall-clock format the game itself writes. `parse_replay_name` reads
    /// filenames as local time, so round-tripping through the machine's own
    /// local clock lands back within a second of `now_sec()` — close enough
    /// for these tests, which only need "recent enough to not be timed out
    /// and close enough to match the REPLAY_WINDOW_S window".
    fn now_replay_name(a: &str, ca: &str, b: &str, cb: &str, game: i64) -> String {
        let ts = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S-000");
        format!("{ts}-{a}({ca})-{b}({cb})-Game{game}.rpl")
    }

    /// No replay on disk yet: the pending game must not be recorded, and
    /// must still be waiting afterwards.
    #[test]
    fn pending_without_replay_records_nothing_yet() {
        let g1 = snap(&[
            ("A", "Cla", "LOCAL", &[("wins", 1.0)]),
            ("B", "Kra", "LOCAL", &[("losses", 1.0)]),
        ]);
        let r = to_game_result(diff(&Map::new(), &g1)).unwrap();

        let dir = std::env::temp_dir().join(format!("statstest_pend1_{}", std::process::id()));
        let replays = dir.join("replays"); // left empty — replay hasn't landed yet
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&replays).unwrap();

        let mut p = producer(&dir, &replays, 180.0);
        // `at` is "just now" — well inside PENDING_TIMEOUT_S, so this must
        // stay pending rather than being forced through unmatched.
        p.pending = Some(PendingGame {
            result: r,
            at: now_sec(),
            detected_at: std::time::Instant::now(),
        });

        p.poll();

        assert!(
            !p.machine.has_open_set(),
            "no replay yet -> nothing should be recorded"
        );
        assert!(p.pending.is_some(), "the game must still be held pending");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Once a matching replay appears on disk, the next poll records the
    /// game — recovering the opponent (ONLINE games only move the local
    /// tag's stats) and the GameN from the replay filename.
    #[test]
    fn pending_resolves_once_replay_appears_with_opponent_and_gamenum() {
        // Simulates an ONLINE game: only the local tag's stats moved in the
        // save, so the opponent is only knowable from the replay.
        let g_online = snap(&[("ME", "Fle", "ONLINE", &[("wins", 1.0)])]);
        let r = to_game_result(diff(&Map::new(), &g_online)).unwrap();
        let fname = now_replay_name("ME", "Fle", "OPP", "Kra", 1);
        let rep = parse_replay_name(&fname).unwrap();

        let dir = std::env::temp_dir().join(format!("statstest_pend2_{}", std::process::id()));
        let replays = dir.join("replays");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&replays).unwrap();

        let mut p = producer(&dir, &replays, 180.0);
        p.pending = Some(PendingGame {
            result: r,
            at: rep.epoch,
            detected_at: std::time::Instant::now(),
        });

        p.poll(); // replay still missing -> stays pending
        assert!(!p.machine.has_open_set());

        // The replay lands on disk (mirrors the measured 9-16s lag).
        std::fs::write(replays.join(fname), []).unwrap();

        p.poll(); // now it can be resolved
        assert!(p.pending.is_none());
        assert!(p.machine.has_open_set());

        let matches = &p.machine.set.as_ref().unwrap().matches;
        assert_eq!(matches.len(), 1);
        let players = matches[0]["players"].as_array().unwrap();
        assert_eq!(players.len(), 2, "opponent recovered from the replay");
        let opp = players.iter().find(|pl| pl["name"] == "OPP").unwrap();
        assert_eq!(opp["character"], "Kragg");
        assert_eq!(matches[0]["gameNumber"].as_i64(), Some(1));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A mirror matchup (both players on the same character) must still get
    /// distinct slots. Character alone can't tell the replay's two entries
    /// apart, so before slot assignment tried name first, the opponent's
    /// search for "whoever in the replay is playing Clairen" found the same
    /// first match the local player's identical search had already found,
    /// and both players ended up on slot 0. Exactly this showed up live: the
    /// operator console's per-game strip reads the winner off a slot number,
    /// so a shared slot rings BOTH characters as the winner of that game.
    #[test]
    fn mirror_matchup_gets_distinct_slots_from_the_replay() {
        let g_online = snap(&[("BRUJITA", "Cla", "ONLINE", &[("wins", 1.0)])]);
        let r = to_game_result(diff(&Map::new(), &g_online)).unwrap();
        let fname = now_replay_name("BRUJITA", "Cla", "DumbledalftheWizard", "Cla", 1);
        let rep = parse_replay_name(&fname).unwrap();

        let dir = std::env::temp_dir().join(format!("statstest_mirror_{}", std::process::id()));
        let replays = dir.join("replays");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&replays).unwrap();
        std::fs::write(replays.join(&fname), []).unwrap();

        let mut p = producer(&dir, &replays, 180.0);
        p.pending = Some(PendingGame {
            result: r,
            at: rep.epoch,
            detected_at: std::time::Instant::now(),
        });
        p.poll();

        assert!(p.pending.is_none());
        let matches = &p.machine.set.as_ref().unwrap().matches;
        let players = matches[0]["players"].as_array().unwrap();
        assert_eq!(players.len(), 2);
        let brujita = players.iter().find(|pl| pl["name"] == "BRUJITA").unwrap();
        let dumbledalf = players
            .iter()
            .find(|pl| pl["name"] == "DumbledalftheWizard")
            .unwrap();
        assert_eq!(brujita["character"], "Clairen");
        assert_eq!(dumbledalf["character"], "Clairen");
        assert_ne!(
            brujita["slot"], dumbledalf["slot"],
            "a mirror matchup must not collapse both players onto the same slot"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The save's tag ("JUGZ!") differs from the replay's account name
    /// ("jugeeya"), so in a mirror the opponent used to be taken from the
    /// replay as the local player's own entry ("JUGZ! vs jugeeya").
    #[test]
    fn online_mirror_picks_the_opponent_not_the_local_account() {
        let g = snap(&[("JUGZ!", "Fle", "ONLINE", &[("wins", 1.0)])]);
        let r = to_game_result(diff(&Map::new(), &g)).unwrap();
        let rep = Replay {
            iso: String::new(),
            epoch: 0,
            game: 2,
            players: vec![
                crate::stats::ReplayPlayer { name: "jugeeya".into(), char_code: "Fle".into() },
                crate::stats::ReplayPlayer { name: "Judge".into(), char_code: "Fle".into() },
            ],
            decoded: None,
            header: None,
        };
        let seen: HashMap<String, u32> =
            [("jugeeya".to_string(), 5), ("Judge".to_string(), 1)].into();
        let players = SetMachine::players(&r, Some(&rep), &seen);
        let names: Vec<_> = players.iter().map(|p| p["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["JUGZ!", "Judge"]);
        assert_eq!(players[0]["slot"], 0);
        assert_eq!(players[1]["slot"], 1);
    }

    /// LOCAL replays are named `Player1/Player2` and list the sides in a
    /// different order from game to game, so the replay index can't be the
    /// slot. A set where B wins game 2 used to credit A (the slot that "won"
    /// game 2 was the one whose count ticked), swapping players and scores.
    #[test]
    fn local_slots_stay_with_the_player_when_the_replay_order_flips() {
        let dir = std::env::temp_dir().join(format!("statstest_pin_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut m = SetMachine::new(&dir, Box::new(|_| {}), None).unwrap();
        let rp = |a: (&str, &str), b: (&str, &str), game| Replay {
            iso: String::new(),
            epoch: 1_000 + game,
            game,
            players: vec![
                crate::stats::ReplayPlayer { name: a.0.into(), char_code: a.1.into() },
                crate::stats::ReplayPlayer { name: b.0.into(), char_code: b.1.into() },
            ],
            decoded: None,
            header: None,
        };
        let res = |winner: (&str, &str), loser: (&str, &str)| {
            let g = snap(&[
                (winner.0, winner.1, "LOCAL", &[("wins", 1.0)]),
                (loser.0, loser.1, "LOCAL", &[("losses", 1.0)]),
            ]);
            to_game_result(diff(&Map::new(), &g)).unwrap()
        };
        let (s, b) = (("SCHLONG", "Lar"), ("BUB:)", "Zet"));
        // Replay side order flips; B wins game 2 but A wins 1 and 3.
        m.record_game(&res(s, b), Some(&rp(("Player2", "Zet"), ("Player1", "Lar"), 1)), 1_001);
        m.record_game(&res(b, s), Some(&rp(("Player1", "Lar"), ("Player2", "Zet"), 2)), 1_002);
        m.record_game(&res(s, b), Some(&rp(("Player1", "Lar"), ("Player2", "Zet"), 3)), 1_003);
        let st = m.set.as_ref().unwrap();
        let slot = |g: usize, name: &str| {
            st.matches[g]["players"]
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["name"] == name)
                .unwrap()["slot"]
                .clone()
        };
        for g in 0..3 {
            assert_eq!(slot(g, "SCHLONG"), slot(0, "SCHLONG"), "game {g}");
            assert_ne!(slot(g, "SCHLONG"), slot(g, "BUB:)"));
        }
        let games = crate::matching::derive_games(&json!({ "matches": st.matches }));
        let winners: Vec<Value> = games
            .as_array()
            .unwrap()
            .iter()
            .map(|g| g["winnerSlot"].clone())
            .collect();
        assert_eq!(winners, [slot(0, "SCHLONG"), slot(0, "BUB:)"), slot(0, "SCHLONG")]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Winner-stays stations don't always restart the game counter: a pair
    /// with nobody from the open set in it is a new set, not more games.
    #[test]
    fn a_game_with_no_one_from_the_open_set_starts_a_new_set() {
        let dir = std::env::temp_dir().join(format!("statstest_split_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut m = SetMachine::new(&dir, Box::new(|_| {}), None).unwrap();
        let res = |w: (&str, &str), l: (&str, &str)| {
            let g = snap(&[
                (w.0, w.1, "LOCAL", &[("wins", 1.0)]),
                (l.0, l.1, "LOCAL", &[("losses", 1.0)]),
            ]);
            to_game_result(diff(&Map::new(), &g)).unwrap()
        };
        m.record_game(&res(("A", "Fle"), ("B", "Zet")), None, 1_000);
        m.record_game(&res(("C", "Kra"), ("D", "Lox")), None, 1_200);
        assert_eq!(m.set.as_ref().unwrap().matches.len(), 1);
        assert_eq!(m.history.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The safety valve: a pending game older than PENDING_TIMEOUT_S is
    /// eventually recorded without a replay rather than lost forever.
    #[test]
    fn pending_past_timeout_is_recorded_without_replay() {
        let g1 = snap(&[
            ("A", "Cla", "LOCAL", &[("wins", 1.0)]),
            ("B", "Kra", "LOCAL", &[("losses", 1.0)]),
        ]);
        let r = to_game_result(diff(&Map::new(), &g1)).unwrap();

        let dir = std::env::temp_dir().join(format!("statstest_pend3_{}", std::process::id()));
        let replays = dir.join("replays"); // left empty — no replay will ever show up
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&replays).unwrap();

        let mut p = producer(&dir, &replays, 180.0);
        let at = now_sec() - StatsProducer::PENDING_TIMEOUT_S - 1;
        p.pending = Some(PendingGame {
            result: r,
            at,
            detected_at: std::time::Instant::now()
                - std::time::Duration::from_secs(StatsProducer::PENDING_TIMEOUT_S as u64 + 1),
        });

        p.poll(); // no replay, but past the timeout -> forced through

        assert!(p.pending.is_none());
        assert!(p.machine.has_open_set());
        let matches = &p.machine.set.as_ref().unwrap().matches;
        assert_eq!(matches[0]["gameNumber"], Value::Null); // no replay -> no GameN

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// idle_check must not finalize the open set while a game is pending —
    /// otherwise the set could close moments before the pending game lands
    /// and would get split in two.
    #[test]
    fn idle_check_is_suppressed_while_a_game_is_pending() {
        let g1 = snap(&[
            ("A", "Cla", "LOCAL", &[("wins", 1.0)]),
            ("B", "Kra", "LOCAL", &[("losses", 1.0)]),
        ]);
        let r = to_game_result(diff(&Map::new(), &g1)).unwrap();
        let rep = parse_replay_name("2026-07-23_19-00-00-000-A(Cla)-B(Kra)-Game1.rpl").unwrap();

        let dir = std::env::temp_dir().join(format!("statstest_pend4_{}", std::process::id()));
        let replays = dir.join("replays");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&replays).unwrap();

        // idle_s tiny enough that it would fire immediately if not guarded.
        let mut p = producer(&dir, &replays, 0.001);
        p.machine.record_game(&r, Some(&rep), rep.epoch);
        p.machine.last_game_at =
            Some(std::time::Instant::now() - std::time::Duration::from_secs(10)); // well past idle_s

        // A second game's diff just landed but its replay hasn't yet.
        let r2 = to_game_result(diff(&Map::new(), &g1)).unwrap();
        p.pending = Some(PendingGame {
            result: r2,
            at: now_sec(),
            detected_at: std::time::Instant::now(),
        });

        p.poll(); // idle_s has clearly elapsed, but a game is pending

        assert!(
            p.machine.has_open_set(),
            "set must stay open while a game is pending"
        );
        let sets_written = std::fs::read_dir(dir.join("out").join("sets"))
            .unwrap()
            .count();
        assert_eq!(sets_written, 0, "idle_check must not have fired");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// If a second save change arrives while one game is still pending, the
    /// older one is flushed (forced, replay or not) before the new one is
    /// stored — order is preserved and neither game is dropped.
    #[test]
    fn second_pending_game_flushes_the_first_in_order() {
        let g1 = snap(&[
            ("A", "Cla", "LOCAL", &[("wins", 1.0)]),
            ("B", "Kra", "LOCAL", &[("losses", 1.0)]),
        ]);
        let r1 = to_game_result(diff(&Map::new(), &g1)).unwrap();
        let r2 = to_game_result(diff(&Map::new(), &g1)).unwrap();

        let dir = std::env::temp_dir().join(format!("statstest_pend5_{}", std::process::id()));
        let replays = dir.join("replays"); // no replays land for either game
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&replays).unwrap();

        let mut p = producer(&dir, &replays, 180.0);
        p.pending = Some(PendingGame {
            result: r1,
            at: now_sec() - 5,
            detected_at: std::time::Instant::now(),
        });
        // Directly exercises poll()'s "flush the old pending game first"
        // branch by taking the existing pending game and forcing it through
        // exactly as poll() would when a fresh result arrives.
        let prev = p.pending.take().unwrap();
        p.try_record_pending(&prev, true);
        p.pending = Some(PendingGame {
            result: r2,
            at: now_sec(),
            detected_at: std::time::Instant::now(),
        });

        assert!(p.machine.has_open_set());
        let matches = &p.machine.set.as_ref().unwrap().matches;
        assert_eq!(
            matches.len(),
            1,
            "the first pending game was flushed, unmatched"
        );
        assert!(
            p.pending.is_some(),
            "the second game is now the one pending"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A clock that has stepped forward (NTP resync, manual correction) must
    /// not force a pending game through early: `at` (wall clock) looks like
    /// it happened long ago, but `detected_at` (monotonic, injected here to
    /// stand in for "the clock jumped after this was captured") shows only
    /// an instant has really elapsed, so the safety valve must stay quiet.
    #[test]
    fn pending_timeout_ignores_a_forward_wall_clock_jump() {
        let g1 = snap(&[
            ("A", "Cla", "LOCAL", &[("wins", 1.0)]),
            ("B", "Kra", "LOCAL", &[("losses", 1.0)]),
        ]);
        let r = to_game_result(diff(&Map::new(), &g1)).unwrap();

        let dir = std::env::temp_dir().join(format!("statstest_pend6_{}", std::process::id()));
        let replays = dir.join("replays"); // left empty - replay never lands
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&replays).unwrap();

        let mut p = producer(&dir, &replays, 180.0);
        p.pending = Some(PendingGame {
            result: r,
            // Wall clock says this happened ages ago (as if the system
            // clock had jumped forward well past PENDING_TIMEOUT_S since).
            at: now_sec() - StatsProducer::PENDING_TIMEOUT_S * 100,
            // But real elapsed time (monotonic) is "just now".
            detected_at: std::time::Instant::now(),
        });

        p.poll();

        assert!(
            p.pending.is_some(),
            "monotonic elapsed time is tiny, so the timeout must not have fired \
             even though the wall-clock delta alone would say otherwise"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A clock that has stepped backward must not hide a real timeout: `at`
    /// (wall clock) looks like it's in the future relative to "now" (as a
    /// naive `now_sec() - at` would go negative and never exceed the
    /// timeout), but `detected_at` (monotonic) correctly shows the game has
    /// really been pending longer than PENDING_TIMEOUT_S, so it must still
    /// be forced through rather than held forever.
    #[test]
    fn pending_timeout_still_fires_after_a_backward_wall_clock_jump() {
        let g1 = snap(&[
            ("A", "Cla", "LOCAL", &[("wins", 1.0)]),
            ("B", "Kra", "LOCAL", &[("losses", 1.0)]),
        ]);
        let r = to_game_result(diff(&Map::new(), &g1)).unwrap();

        let dir = std::env::temp_dir().join(format!("statstest_pend7_{}", std::process::id()));
        let replays = dir.join("replays"); // left empty - replay never lands
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&replays).unwrap();

        let mut p = producer(&dir, &replays, 180.0);
        p.pending = Some(PendingGame {
            result: r,
            // Wall clock looks like it's in the future (as if the system
            // clock had jumped backward after this was captured) - a naive
            // `now_sec() - at` here is negative and would never time out.
            at: now_sec() + 10_000,
            // But real elapsed time (monotonic) is genuinely well past
            // PENDING_TIMEOUT_S.
            detected_at: std::time::Instant::now()
                - std::time::Duration::from_secs(StatsProducer::PENDING_TIMEOUT_S as u64 + 1),
        });

        p.poll();

        assert!(
            p.pending.is_none(),
            "monotonic elapsed time genuinely exceeds the timeout, so it must \
             fire despite the wall clock appearing to be in the future"
        );
        assert!(p.machine.has_open_set(), "the game was still recorded");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Same wall-clock-jump immunity, for the idle timer: `last_game_at` is
    /// monotonic, so it cannot be fooled by feeding it a stale-looking
    /// instant the way the old `now_sec()`-based version could be by an
    /// actual clock jump.
    #[test]
    fn idle_check_uses_monotonic_elapsed_time() {
        let dir = std::env::temp_dir().join(format!("statstest_idle_mono_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut m = SetMachine::new(&dir, Box::new(|_| {}), None).unwrap();
        let g1 = snap(&[
            ("A", "Cla", "LOCAL", &[("wins", 1.0)]),
            ("B", "Kra", "LOCAL", &[("losses", 1.0)]),
        ]);
        let r = to_game_result(diff(&Map::new(), &g1)).unwrap();
        let rep = parse_replay_name("2026-07-23_19-00-00-000-A(Cla)-B(Kra)-Game1.rpl").unwrap();
        m.record_game(&r, Some(&rep), rep.epoch);

        // idle_s generous enough that the file writes record_game() just did
        // can't possibly have eaten it, but the deliberate backward-shifted
        // check below is still comfortably past it; a fresh Instant (elapsed
        // well under a second) must NOT exceed this.
        m.idle_check(5.0);
        assert!(
            m.has_open_set(),
            "an Instant captured moments ago should not read as idle-elapsed yet"
        );

        // Now push last_game_at genuinely backward via the monotonic clock
        // (not a wall-clock trick) and confirm idle_check does fire once
        // real elapsed time exceeds idle_s.
        m.last_game_at = Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
        m.idle_check(0.001);
        assert!(
            !m.has_open_set(),
            "idle_check should finalize once real elapsed time exceeds idle_s"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- Journal (crash/restart durability) --------------------------------

    /// A game recorded, journaled, then read back by a fresh `SetMachine`
    /// (standing in for a process restart) should come back with the same
    /// open set - the basic round trip the rest of the durability behaviour
    /// builds on.
    #[test]
    fn journal_round_trips_an_open_set() {
        let dir = std::env::temp_dir().join(format!("statstest_journal_rt_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let g1 = snap(&[
            ("A", "Cla", "LOCAL", &[("wins", 1.0)]),
            ("B", "Kra", "LOCAL", &[("losses", 1.0)]),
        ]);
        let r = to_game_result(diff(&Map::new(), &g1)).unwrap();
        let rep = parse_replay_name("2026-07-23_19-00-00-000-A(Cla)-B(Kra)-Game1.rpl").unwrap();

        let mut m = SetMachine::new(&dir, Box::new(|_| {}), None).unwrap();
        m.record_game(&r, Some(&rep), rep.epoch);
        m.write_journal(None); // no pending game in this scenario
        assert!(m.journal_path().is_file());

        // A fresh SetMachine over the same out dir, as if the process had
        // just restarted.
        let mut m2 = SetMachine::new(&dir, Box::new(|_| {}), None).unwrap();
        let resume = m2.resume_journal(180.0); // generous idle bound; this journal is seconds old
        assert!(resume.pending.is_none());
        assert!(m2.has_open_set(), "the open set should have been resumed");
        assert_eq!(m2.set.as_ref().unwrap().matches.len(), 1);
        assert_eq!(
            m2.set.as_ref().unwrap().id,
            m.set.as_ref().unwrap().id,
            "the resumed set should be the same set, not a fresh one"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A journal within the staleness bound resumes with its monotonic
    /// timers correctly reconstituted from the wall clock: `last_game_at`
    /// must reflect the real elapsed time since the last game (here, ~60s),
    /// not zero (which would fail to idle-finalize when it should) and not
    /// some inflated value (which would finalize immediately when it
    /// shouldn't).
    #[test]
    fn resume_reconstitutes_the_monotonic_idle_timer_from_wall_clock() {
        let dir =
            std::env::temp_dir().join(format!("statstest_journal_resume_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // A journal as if the process had been killed 60s ago mid-set.
        let past = now_sec() - 60;
        let open_set = OpenSet {
            id: "20260723_190000".into(),
            start_epoch: past,
            start_iso: iso_of(past),
            first_match_start_iso: Some(iso_of(past)),
            matches: vec![json!({"index": 1, "players": []})],
            wins_by_name: Map::new(),
            mode: Some("LOCAL".into()),
            wins_required: None,
        };
        let journal = json!({
            "savedAtWall": past,
            "openSet": open_set_to_json(&open_set, Some(past)),
            "pending": Value::Null,
        });
        std::fs::write(
            dir.join("open-set.json"),
            serde_json::to_string_pretty(&journal).unwrap(),
        )
        .unwrap();

        let mut m = SetMachine::new(&dir, Box::new(|_| {}), None).unwrap();
        let resume = m.resume_journal(420.0); // default idle bound; 60s old is well inside
        assert!(resume.pending.is_none());
        assert!(
            m.has_open_set(),
            "a 60s-old journal within a 420s idle bound should resume, not finalize"
        );

        let elapsed = m.last_game_at.unwrap().elapsed().as_secs_f64();
        assert!(
            (59.0..90.0).contains(&elapsed),
            "reconstituted elapsed time should be ~60s, was {elapsed}"
        );

        // Proof the 60s really carried across the restart (not reset to
        // "just now"): idle_check with idle_s below that must fire now,
        // where it would not have if last_game_at had come back as fresh.
        m.idle_check(30.0);
        assert!(
            !m.has_open_set(),
            "idle_check should finalize once the reconstituted elapsed time exceeds idle_s"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A journal from long before the idle bound (hours, not seconds) must
    /// not be resumed as the live set - that would glue unrelated future
    /// games onto a set that, by the app's own idle rule, ended long ago.
    /// Its games did happen, though, so they're finalized as a completed set
    /// instead of just being dropped.
    #[test]
    fn stale_journal_is_finalized_as_a_completed_set_not_resumed() {
        let dir =
            std::env::temp_dir().join(format!("statstest_journal_stale_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let past = now_sec() - 3 * 3600; // three hours ago
        let open_set = OpenSet {
            id: "20260723_120000".into(),
            start_epoch: past,
            start_iso: iso_of(past),
            first_match_start_iso: Some(iso_of(past)),
            matches: vec![json!({"index": 1, "players": []})],
            wins_by_name: Map::new(),
            mode: Some("LOCAL".into()),
            wins_required: None,
        };
        let journal = json!({
            "savedAtWall": past,
            "openSet": open_set_to_json(&open_set, Some(past)),
            "pending": Value::Null,
        });
        std::fs::write(
            dir.join("open-set.json"),
            serde_json::to_string_pretty(&journal).unwrap(),
        )
        .unwrap();

        let mut m = SetMachine::new(&dir, Box::new(|_| {}), None).unwrap();
        let resume = m.resume_journal(420.0); // idle bound (7 min) far shorter than 3h
        assert!(resume.pending.is_none());
        assert!(
            !m.has_open_set(),
            "a 3-hour-old journal must not be resumed as the live set"
        );

        let files: Vec<_> = std::fs::read_dir(dir.join("sets"))
            .unwrap()
            .flatten()
            .collect();
        assert_eq!(
            files.len(),
            1,
            "the stale journal's games should be finalized to disk instead of dropped"
        );

        assert!(
            !m.journal_path().is_file(),
            "the stale journal must be removed so it can't be resurrected on a later restart"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A corrupt/truncated/unparseable journal must never prevent startup -
    /// exercised through the real startup path (`StatsProducer::new`), which
    /// is what actually runs on app launch.
    #[test]
    fn corrupt_journal_does_not_prevent_startup() {
        let dir =
            std::env::temp_dir().join(format!("statstest_journal_corrupt_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("open-set.json"), b"{ this is not valid json [[[").unwrap();

        let p = StatsProducer::new(
            &dir.join("missing.sav"),
            &dir.join("replays"),
            &dir,
            420.0,
            Box::new(|_| {}),
            None,
        );
        assert!(p.is_ok(), "a corrupt journal must never prevent startup");
        let p = p.unwrap();
        assert!(!p.machine.has_open_set());
        assert!(
            !dir.join("open-set.json").is_file(),
            "the corrupt journal should be cleaned up rather than left to fail again next time"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Finalizing a set normally (not via a stale-journal recovery) removes
    /// the journal - a later restart must not find and resurrect it.
    #[test]
    fn journal_removed_on_normal_finalize() {
        let dir =
            std::env::temp_dir().join(format!("statstest_journal_cleanup_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let g1 = snap(&[
            ("A", "Cla", "LOCAL", &[("wins", 1.0)]),
            ("B", "Kra", "LOCAL", &[("losses", 1.0)]),
        ]);
        let r = to_game_result(diff(&Map::new(), &g1)).unwrap();
        let rep = parse_replay_name("2026-07-23_19-00-00-000-A(Cla)-B(Kra)-Game1.rpl").unwrap();

        let mut m = SetMachine::new(&dir, Box::new(|_| {}), None).unwrap();
        m.record_game(&r, Some(&rep), rep.epoch);
        m.write_journal(None);
        assert!(
            m.journal_path().is_file(),
            "sanity check: journal exists before finalize"
        );

        m.finalize(Close::NextSet);
        assert!(
            !m.journal_path().is_file(),
            "finalize must remove the journal"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A pending game (detected, but still waiting on its replay) survives a
    /// restart too, via the same journal - and its monotonic
    /// `PENDING_TIMEOUT_S` timer is correctly reconstituted from wall clock,
    /// so it doesn't immediately get forced through as unmatched right after
    /// resuming.
    #[test]
    fn pending_game_survives_the_journal_round_trip() {
        let g_online = snap(&[("ME", "Fle", "ONLINE", &[("wins", 1.0)])]);
        let r = to_game_result(diff(&Map::new(), &g_online)).unwrap();

        let dir =
            std::env::temp_dir().join(format!("statstest_journal_pending_{}", std::process::id()));
        let replays = dir.join("replays");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&replays).unwrap();

        let mut p = producer(&dir, &replays, 420.0);
        p.pending = Some(PendingGame {
            result: r,
            at: now_sec(),
            detected_at: std::time::Instant::now(),
        });
        p.write_journal();
        assert!(p.machine.journal_path().is_file());

        // A brand-new StatsProducer over the same out dir, as if the process
        // had just restarted.
        let p2 = producer(&dir, &replays, 420.0);
        assert!(
            p2.pending.is_some(),
            "the pending game should have been resumed from the journal"
        );
        let pending = p2.pending.as_ref().unwrap();
        assert_eq!(pending.result.winners[0].tag, "ME");
        assert_eq!(pending.at, p.pending.as_ref().unwrap().at);
        // Reconstituted from "just now", not from zero and not already past
        // PENDING_TIMEOUT_S - either would make it resolve incorrectly on
        // the very next poll.
        assert!(
            pending.detected_at.elapsed().as_secs_f64() < 5.0,
            "detected_at should reconstitute to ~now, not drift or reset oddly"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn ranked(won: bool) -> GameResult {
        let cat = if won { "wins" } else { "losses" };
        to_game_result(diff(&Map::new(), &snap(&[("JUGZ!", "Fle", "RANKED", &[(cat, 1.0)])]))).unwrap()
    }

    fn tmp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("statstest_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    /// 2026-12-11: lost 1-2 to ThePeoplesLesbian, but game 3's replay came
    /// 1m59s late, so it was recorded with only the local tag. The loss went
    /// uncounted and, the set winner being read off that last game alone,
    /// the set went to JUGZ!.
    #[test]
    fn a_last_game_without_a_replay_keeps_the_sets_opponent() {
        let dir = tmp_dir("inherit");
        let mut m = SetMachine::new(&dir, Box::new(|_| {}), None).unwrap();
        let r1 = parse_replay_name("2026-12-11_11-51-05-675-jugeeya(Fle)-ThePeoplesLesbian(Bur)-Game1.rpl").unwrap();
        let r2 = parse_replay_name("2026-12-11_11-56-05-162-jugeeya(Fle)-ThePeoplesLesbian(Bur)-Game2.rpl").unwrap();
        m.record_game(&ranked(false), Some(&r1), r1.epoch);
        m.record_game(&ranked(true), Some(&r2), r2.epoch);
        m.record_game(&ranked(false), None, r2.epoch + 250);

        let last = m.set.as_ref().unwrap().matches.last().unwrap().clone();
        assert_eq!(last["opponentInferred"], json!(true));
        let names: Vec<&str> = last["players"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap()).collect();
        assert!(names.contains(&"ThePeoplesLesbian"), "{names:?}");

        m.finalize(Close::NextSet);
        let t = m.tallies()["JUGZ!"];
        assert_eq!((t.game_wins, t.game_losses), (1, 2));
        assert_eq!((t.set_wins, t.set_losses), (0, 1));
        let f = std::fs::read_dir(dir.join("sets")).unwrap().next().unwrap().unwrap().path();
        let set: Value = serde_json::from_str(&std::fs::read_to_string(f).unwrap()).unwrap();
        assert_eq!(set["winnerName"], json!("ThePeoplesLesbian"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_loss_with_no_known_opponent_still_counts() {
        let dir = tmp_dir("lonely_loss");
        let mut m = SetMachine::new(&dir, Box::new(|_| {}), None).unwrap();
        m.record_game(&ranked(false), None, 1_797_000_000);
        assert_eq!(m.tallies()["JUGZ!"].game_losses, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The set winner comes from every game: an opponent missing from the
    /// last one (nothing to inherit it from) doesn't hand over the set.
    #[test]
    fn standings_come_from_every_game_not_just_the_last() {
        let dir = tmp_dir("standings");
        let mut m = SetMachine::new(&dir, Box::new(|_| {}), None).unwrap();
        let r1 = parse_replay_name("2026-12-11_12-04-47-427-Vern(Bur)-jugeeya(Fle)-Game1.rpl").unwrap();
        let r2 = parse_replay_name("2026-12-11_12-08-44-114-Vern(Bur)-jugeeya(Fle)-Game2.rpl").unwrap();
        m.record_game(&ranked(false), Some(&r1), r1.epoch);
        m.record_game(&ranked(false), Some(&r2), r2.epoch);
        // a last game whose players lost the opponent entirely
        let set = m.set.as_mut().unwrap();
        let mut lone = set.matches.last().unwrap().clone();
        lone["players"] = json!([lone["players"].as_array().unwrap().iter().find(|p| p["name"] == "JUGZ!").unwrap()]);
        set.matches.push(lone);
        let st = SetMachine::standings(m.set.as_ref().unwrap());
        assert_eq!(st.len(), 2);
        let vern = st.iter().find(|p| p["name"] == "Vern").unwrap();
        assert_eq!(vern["wins"], json!(2));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A replay landing after the game was forced through re-records it: a
    /// different opponent on Game 1 splits it off into its own set instead
    /// of leaving it inherited into the previous one.
    #[test]
    fn a_late_replay_re_records_the_game() {
        let dir = tmp_dir("backfill");
        let replays = dir.join("replays");
        std::fs::create_dir_all(&replays).unwrap();
        let mut p = producer(&dir, &replays, 420.0);
        let r1 = parse_replay_name("2026-12-11_12-04-47-427-Vern(Bur)-jugeeya(Fle)-Game1.rpl").unwrap();
        p.machine.record_game(&ranked(true), Some(&r1), r1.epoch);

        let pending = PendingGame { result: ranked(false), at: now_sec(), detected_at: std::time::Instant::now() };
        assert!(p.try_record_pending(&pending, true));
        assert_eq!(p.machine.set.as_ref().unwrap().matches.len(), 2, "inherited into Vern's set");

        let name = now_replay_name("jugeeya", "Fle", "DeagyBeagy", "Bur", 1);
        std::fs::write(replays.join(name), b"").unwrap();
        p.poll();

        let sets: Vec<_> = std::fs::read_dir(dir.join("out").join("sets")).unwrap().collect();
        assert_eq!(sets.len(), 1, "Vern's set finalized at 1-0");
        let open = p.machine.set.as_ref().unwrap();
        assert_eq!(open.matches.len(), 1);
        let names: Vec<&str> = open.matches[0]["players"].as_array().unwrap().iter().map(|q| q["name"].as_str().unwrap()).collect();
        assert!(names.contains(&"DeagyBeagy"), "{names:?}");
        assert!(open.matches[0].get("opponentInferred").is_none());
        let t = p.machine.tallies()["JUGZ!"];
        assert_eq!((t.game_wins, t.game_losses, t.set_wins), (1, 1, 1));
        assert!(p.unmatched.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Once another game has been recorded on top, a late replay is ignored.
    #[test]
    fn a_late_replay_after_more_games_leaves_things_alone() {
        let dir = tmp_dir("backfill_late");
        let replays = dir.join("replays");
        std::fs::create_dir_all(&replays).unwrap();
        let mut p = producer(&dir, &replays, 420.0);
        let r1 = parse_replay_name("2026-12-11_12-04-47-427-Vern(Bur)-jugeeya(Fle)-Game1.rpl").unwrap();
        p.machine.record_game(&ranked(true), Some(&r1), r1.epoch);
        let pending = PendingGame { result: ranked(false), at: now_sec(), detected_at: std::time::Instant::now() };
        p.try_record_pending(&pending, true);
        p.machine.record_game(&ranked(true), None, now_sec() + 200);
        std::fs::write(replays.join(now_replay_name("jugeeya", "Fle", "DeagyBeagy", "Bur", 1)), b"").unwrap();
        p.poll();
        assert_eq!(p.machine.set.as_ref().unwrap().matches.len(), 3);
        assert!(p.unmatched.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn plain(winner: &str, loser: &str) -> GameResult {
        to_game_result(diff(&Map::new(), &snap(&[
            (winner, "Cla", "LOCAL", &[("wins", 1.0)]),
            (loser, "Kra", "LOCAL", &[("losses", 1.0)]),
        ])))
        .unwrap()
    }

    fn pending(result: GameResult) -> PendingGame {
        PendingGame { result, at: now_sec(), detected_at: std::time::Instant::now() }
    }

    /// A new pair's first game, forced through without its replay, closes the
    /// old set; the late replay records that game again and must not list the
    /// old set a second time.
    #[test]
    fn a_late_replay_does_not_duplicate_the_set_it_closed() {
        let dir = tmp_dir("backfill_dup");
        let replays = dir.join("replays");
        std::fs::create_dir_all(&replays).unwrap();
        let mut p = producer(&dir, &replays, 420.0);
        p.machine.record_game(&plain("A", "B"), None, now_sec() - 300);
        assert!(p.try_record_pending(&pending(plain("C", "D")), true));
        assert_eq!(p.machine.history().len(), 1);
        std::fs::write(replays.join(now_replay_name("C", "Cla", "D", "Kra", 1)), b"").unwrap();
        p.poll();
        assert!(p.unmatched.is_none(), "the replay was used");
        assert_eq!(p.machine.history().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A game that closed its own set is final, late replay or not: the set
    /// file is written and may already be with the hub.
    #[test]
    fn a_late_replay_leaves_a_decided_set_alone() {
        let dir = tmp_dir("backfill_decided");
        let replays = dir.join("replays");
        std::fs::create_dir_all(&replays).unwrap();
        let mut p = producer(&dir, &replays, 420.0);
        p.machine.record_game(&plain("A", "B"), None, now_sec() - 300);
        p.machine.set.as_mut().unwrap().wins_required = Some(2);
        assert!(p.try_record_pending(&pending(plain("A", "B")), true));
        assert!(!p.machine.has_open_set(), "2-0 in a best of 3");
        std::fs::write(replays.join(now_replay_name("A", "Cla", "B", "Kra", 2)), b"").unwrap();
        p.poll();
        assert_eq!(p.machine.history().len(), 1);
        assert_eq!(p.machine.games_recorded(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The closest replay is the game's, not the newest one in the window;
    /// and one game's replay is never used for the next.
    #[test]
    fn a_game_takes_the_closest_replay_no_other_game_used() {
        let dir = tmp_dir("closest_replay");
        let replays = dir.join("replays");
        std::fs::create_dir_all(&replays).unwrap();
        let mut p = producer(&dir, &replays, 420.0);
        let at = parse_replay_name("2026-12-11_12-04-47-427-A(Cla)-B(Kra)-Game1.rpl").unwrap().epoch;
        for t in ["12-04-45", "12-05-20"] {
            std::fs::write(replays.join(format!("2026-12-11_{t}-000-A(Cla)-B(Kra)-Game1.rpl")), b"").unwrap();
        }
        let (r, name) = p.replay_near(at).unwrap();
        assert_eq!(r.epoch, at - 2);
        p.used_replays.insert(name);
        assert_eq!(p.replay_near(at).unwrap().0.epoch, at + 33);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Idle polls leave the disk alone.
    #[test]
    fn polling_does_not_rewrite_the_journal() {
        let dir = tmp_dir("journal_quiet");
        let replays = dir.join("replays");
        std::fs::create_dir_all(&replays).unwrap();
        let mut p = producer(&dir, &replays, 420.0);
        p.machine.record_game(&plain("A", "B"), None, now_sec());
        p.write_journal();
        let journal = p.machine.journal_path();
        std::fs::write(&journal, "untouched").unwrap();
        p.poll();
        assert_eq!(std::fs::read_to_string(&journal).unwrap(), "untouched");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The replay's header dates each game's start; the set ends when its
    /// last game did, however late that was noticed.
    #[test]
    fn a_set_file_carries_real_game_times() {
        let dir = tmp_dir("game_times");
        let mut m = SetMachine::new(&dir, Box::new(|_| {}), None).unwrap();
        let mut r = parse_replay_name("2026-12-11_12-04-47-427-A(Cla)-B(Kra)-Game1.rpl").unwrap();
        r.header = Some(crate::replay_decode::ReplayHeader { duration_s: 173.8, stage: Some("Hodojo".into()) });
        m.record_game(&plain("A", "B"), Some(&r), r.epoch + 9);
        m.finalize(Close::Idle);
        let f = std::fs::read_dir(dir.join("sets")).unwrap().next().unwrap().unwrap().path();
        let set: Value = serde_json::from_str(&std::fs::read_to_string(f).unwrap()).unwrap();
        let g = &set["matches"][0];
        assert_eq!(g["startEpoch"], json!(r.epoch - 174));
        assert_eq!(g["durationSeconds"], json!(174));
        assert_eq!(g["stage"], json!("Hodojo"));
        assert_eq!(set["endEpoch"], json!(r.epoch));
        assert_eq!(set["firstMatchStartTime"], json!(iso_of(r.epoch - 174)));
        assert_eq!((&set["complete"], &set["closedBy"]), (&json!(true), &json!("idle")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- replays read for their own record of the game ----

    fn dp(slot: i64, ch: &str, tag: &str, online: Option<&str>, rank: i64, set_wins: i64) -> crate::replay_decode::DecodedPlayer {
        crate::replay_decode::DecodedPlayer {
            slot,
            character: Some(ch.into()),
            tag: Some(tag.into()),
            online_name: online.map(Into::into),
            rank: Some(rank),
            won: None,
            stocks: None,
            set_wins: Some(set_wins),
            set_history: Vec::new(),
        }
    }

    fn decoded(match_type: u8, wins_required: Option<i64>, players: Vec<crate::replay_decode::DecodedPlayer>) -> DecodedReplay {
        DecodedReplay {
            protocol: "test".into(),
            game_version: None,
            match_type,
            finished: true,
            tourney: Some(wins_required.is_some()),
            wins_required,
            players,
        }
    }

    fn local(winner: (&str, &str), loser: (&str, &str)) -> GameResult {
        let g = snap(&[
            (winner.0, winner.1, "LOCAL", &[("wins", 1.0)]),
            (loser.0, loser.1, "LOCAL", &[("losses", 1.0)]),
        ]);
        to_game_result(diff(&Map::new(), &g)).unwrap()
    }

    /// A mirror used to be told apart by which name shows up in fewer
    /// replays; the replay's in-game tags settle it, and the slot.
    #[test]
    fn online_mirror_opponent_comes_from_the_replays_tags() {
        let mut rep = parse_replay_name("2026-12-11_12-13-34-723-Judge(Fle)-jugeeya(Fle)-Game1.rpl").unwrap();
        rep.decoded = Some(decoded(3, Some(2), vec![
            dp(0, "fleet", "JUDGE", Some("Judge"), 0, 1),
            dp(1, "fleet", "JUGZ!", Some("jugeeya"), 1, 0),
        ]));
        // jugeeya is the one seen less often here: the old heuristic would
        // have picked the local account as the opponent
        let seen: HashMap<String, u32> = [("Judge".to_string(), 9), ("jugeeya".to_string(), 1)].into();
        let players = SetMachine::players(&ranked(false), Some(&rep), &seen);
        let got: Vec<_> = players.iter().map(|p| (p["name"].as_str().unwrap(), p["slot"].as_i64().unwrap(), p["won"].as_bool().unwrap())).collect();
        assert_eq!(got, [("JUGZ!", 1, false), ("Judge", 0, true)]);
    }

    /// A replay file named with only the local account (seen 2026-12-09)
    /// still names the opponent inside.
    #[test]
    fn online_opponent_missing_from_the_file_name_is_read_from_the_replay() {
        let mut rep = parse_replay_name("2026-12-09_20-16-01-60-jugeeya(Fle)-Game2.rpl").unwrap();
        rep.decoded = Some(decoded(3, Some(2), vec![
            dp(0, "fleet", "JUGZ!", Some("jugeeya"), 0, 2),
            dp(1, "burnette", "Regend", Some("Regend"), 1, 1),
        ]));
        let players = SetMachine::players(&ranked(true), Some(&rep), &HashMap::new());
        assert_eq!(players.len(), 2);
        assert_eq!(players[1]["name"], "Regend");
        assert_eq!(players[1]["character"], "Burnette");
        assert_eq!(players[1]["won"], false);
    }

    /// LOCAL: slots follow the in-game tags, whatever order the file lists.
    #[test]
    fn local_slots_come_from_in_game_tags() {
        let mut rep = parse_replay_name("2026-12-05_21-21-46-875-Player2(Cla)-Player1(Bur)-Game3.rpl").unwrap();
        rep.decoded = Some(decoded(1, None, vec![
            dp(0, "burnette", "JUGZ!", None, 1, 1),
            dp(1, "clairen", "BUB:)", None, 0, 2),
        ]));
        let players = SetMachine::players(&local(("BUB:)", "Cla"), ("JUGZ!", "Bur")), Some(&rep), &HashMap::new());
        let slot = |n: &str| players.iter().find(|p| p["name"] == n).unwrap()["slot"].as_i64().unwrap();
        assert_eq!((slot("JUGZ!"), slot("BUB:)")), (0, 1));
    }

    /// LOCAL with one side on no profile: the save names one tag, the
    /// replay has the other side's in-game tag (the file says "Player2").
    #[test]
    fn local_side_without_a_profile_gets_its_in_game_tag() {
        let mut rep = parse_replay_name("2026-12-05_21-26-42-808-Player1(Bur)-Player2(Cla)-Game4.rpl").unwrap();
        rep.decoded = Some(decoded(1, None, vec![
            dp(0, "burnette", "JUGZ!", None, 0, 2),
            dp(1, "clairen", "BUB:)", None, 1, 2),
        ]));
        let g = snap(&[("JUGZ!", "Bur", "LOCAL", &[("wins", 1.0)])]);
        let r = to_game_result(diff(&Map::new(), &g)).unwrap();
        let players = SetMachine::players(&r, Some(&rep), &HashMap::new());
        assert_eq!(players[1]["name"], "BUB:)");
        assert_eq!(players[1]["character"], "Clairen");
    }

    /// The save's verdict is kept, but a replay that disagrees is flagged.
    #[test]
    fn a_replay_that_disagrees_with_the_save_is_flagged() {
        let dir = tmp_dir("replay_disagree");
        let logs = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let l2 = logs.clone();
        let mut m = SetMachine::new(&dir, Box::new(move |s| l2.lock().unwrap().push(s.to_string())), None).unwrap();
        let mut rep = parse_replay_name("2026-12-05_21-21-46-875-Player1(Bur)-Player2(Cla)-Game1.rpl").unwrap();
        rep.decoded = Some(decoded(1, None, vec![
            dp(0, "burnette", "JUGZ!", None, 0, 1), // replay: JUGZ! won
            dp(1, "clairen", "BUB:)", None, 1, 0),
        ]));
        m.record_game(&local(("BUB:)", "Cla"), ("JUGZ!", "Bur")), Some(&rep), rep.epoch);
        let g = &m.set.as_ref().unwrap().matches[0];
        assert_eq!(g["replayAgrees"], false);
        assert!(logs.lock().unwrap().iter().any(|l| l.contains("WARNING: the replay says JUGZ!")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Tourney mode on: the set closes the moment a side reaches the wins
    /// required, with the format on the set, not after the idle timeout.
    #[test]
    fn a_set_the_game_says_is_decided_is_finalized_at_once() {
        let dir = tmp_dir("replay_decided");
        let mut m = SetMachine::new(&dir, Box::new(|_| {}), None).unwrap();
        for (game, (w, l), wins) in [(1, (("JUGZ!", "Bur"), ("BUB:)", "Cla")), (1, 0)), (2, (("JUGZ!", "Bur"), ("BUB:)", "Cla")), (2, 0))] {
            let mut rep = parse_replay_name(&format!("2026-12-05_21-2{game}-00-000-Player1(Bur)-Player2(Cla)-Game{game}.rpl")).unwrap();
            rep.decoded = Some(decoded(1, Some(2), vec![
                dp(0, "burnette", "JUGZ!", None, 0, wins.0),
                dp(1, "clairen", "BUB:)", None, 1, wins.1),
            ]));
            m.record_game(&local(w, l), Some(&rep), rep.epoch);
            if game == 1 {
                assert!(m.has_open_set());
                assert_eq!(m.set.as_ref().unwrap().wins_required, Some(2));
            }
        }
        assert!(!m.has_open_set(), "decided set should be closed");
        let set_file = std::fs::read_dir(dir.join("sets")).unwrap().flatten().next().unwrap().path();
        let set: Value = serde_json::from_str(&std::fs::read_to_string(set_file).unwrap()).unwrap();
        assert_eq!(set["winsRequired"], 2);
        assert_eq!(set["winnerName"], "JUGZ!");
        assert_eq!(set["complete"], true);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Tourney mode off (friendlies): nothing closes early.
    #[test]
    fn friendlies_are_not_closed_by_the_replay() {
        let dir = tmp_dir("replay_friendlies");
        let mut m = SetMachine::new(&dir, Box::new(|_| {}), None).unwrap();
        let mut rep = parse_replay_name("2026-12-05_21-20-00-000-Player1(Bur)-Player2(Cla)-Game1.rpl").unwrap();
        rep.decoded = Some(decoded(1, None, vec![
            dp(0, "burnette", "JUGZ!", None, 0, 5),
            dp(1, "clairen", "BUB:)", None, 1, 0),
        ]));
        m.record_game(&local(("JUGZ!", "Bur"), ("BUB:)", "Cla")), Some(&rep), rep.epoch);
        assert!(m.has_open_set());
        assert_eq!(m.set.as_ref().unwrap().wins_required, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 2026-12-12: won a ranked Bo3 2-1, but game 3's replay hadn't landed,
    /// so the set sat open until the idle timeout. Games 1-2's replays had
    /// already said it was a Bo3.
    #[test]
    fn a_set_reaching_the_known_wins_required_closes_without_the_last_replay() {
        let dir = tmp_dir("replay_known_bo3");
        let mut m = SetMachine::new(&dir, Box::new(|_| {}), None).unwrap();
        for (game, won, (mine, theirs)) in [(1, false, (0, 1)), (2, true, (1, 1))] {
            let mut rep = parse_replay_name(&format!(
                "2026-12-12_10-{}-00-000-thebluedusk(Bur)-jugeeya(Fle)-Game{game}.rpl",
                40 + game
            ))
            .unwrap();
            rep.decoded = Some(decoded(3, Some(2), vec![
                dp(0, "burnette", "NOKO::BOX", Some("thebluedusk"), if won { 1 } else { 0 }, theirs),
                dp(1, "fleet", "JUGZ!", Some("jugeeya"), if won { 0 } else { 1 }, mine),
            ]));
            m.record_game(&ranked(won), Some(&rep), rep.epoch);
        }
        assert!(m.has_open_set());
        m.record_game(&ranked(true), None, now_sec()); // game 3, no replay yet
        assert!(!m.has_open_set(), "2-1 in a known Bo3 should close the set");
        let t = m.tallies()["JUGZ!"];
        assert_eq!((t.game_wins, t.game_losses, t.set_wins, t.set_losses), (2, 1, 1, 0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With the live reader on, an online game is recorded from it at once:
    /// opponent, game number and set state, no replay needed.
    #[test]
    fn a_live_result_records_the_game_without_waiting_for_the_replay() {
        use crate::live_reader::{LiveGame, LivePlayer, LiveReader};
        let dir = tmp_dir("live_read");
        let replays = dir.join("replays");
        std::fs::create_dir_all(&replays).unwrap();
        let mut p = producer(&dir, &replays, 420.0);
        let reader = LiveReader::manual();
        let lp = |tag: &str, name: &str, ch: &str, e: i64, won: bool, wins: i64| LivePlayer {
            tag: tag.into(),
            display_name: name.into(),
            steam_id: String::new(),
            char_code: ch.into(),
            entity_index: Some(e),
            is_cpu: false,
            won,
            wins,
            games: 3,
        };
        reader.push(LiveGame {
            at: now_sec() - 3,
            players: vec![lp("opptag", "Opp Account", "Bur", 1, false, 1), lp("JUGZ!", "jugeeya", "Fle", 2, true, 2)],
            tourney: Some(true),
            wins_required: Some(2),
        });
        p.set_live_reader(reader);
        let pending = PendingGame { result: ranked(true), at: now_sec(), detected_at: std::time::Instant::now() };
        assert!(p.try_record_pending(&pending, false), "recorded without a replay");
        // the set was decided in-game (2 wins of 2): closed at once
        assert!(!p.machine.has_open_set());
        let set_file = std::fs::read_dir(dir.join("out").join("sets"))
            .unwrap()
            .flatten()
            .find(|e| e.file_name().to_string_lossy().starts_with("set_"))
            .unwrap()
            .path();
        let set: Value = serde_json::from_str(&std::fs::read_to_string(set_file).unwrap()).unwrap();
        let g = &set["matches"][0];
        assert_eq!(g["gameNumber"], 3);
        assert_eq!(g["liveRead"], true);
        let names: Vec<&str> = g["players"].as_array().unwrap().iter().map(|x| x["name"].as_str().unwrap()).collect();
        assert!(names.contains(&"OppAccount"), "{names:?}");
        assert_eq!(set["winsRequired"], 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A live result that disagrees with the save is not used.
    #[test]
    fn a_live_result_that_disagrees_with_the_save_is_ignored() {
        use crate::live_reader::{LiveGame, LivePlayer, LiveReader};
        let dir = tmp_dir("live_disagree");
        let replays = dir.join("replays");
        std::fs::create_dir_all(&replays).unwrap();
        let mut p = producer(&dir, &replays, 420.0);
        let reader = LiveReader::manual();
        reader.push(LiveGame {
            at: now_sec(),
            players: vec![LivePlayer {
                tag: "JUGZ!".into(),
                display_name: String::new(),
                steam_id: String::new(),
                char_code: "Fle".into(),
                entity_index: None,
                is_cpu: false,
                won: false,
                wins: 0,
                games: 1,
            }],
            tourney: None,
            wins_required: None,
        });
        p.set_live_reader(reader);
        let pending = PendingGame { result: ranked(true), at: now_sec(), detected_at: std::time::Instant::now() };
        assert!(!p.try_record_pending(&pending, false), "still waits for the replay");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
