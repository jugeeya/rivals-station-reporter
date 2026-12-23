//! Reads each game's result out of the running game's memory the moment it
//! ends: both players' tags, online names and characters, who won, and the
//! set state. Opt-in (see the app's settings); strictly read-only — it never
//! writes to, attaches to, or injects into the game.
//!
//! Why: an online game's replay, which is where the opponent and set state
//! otherwise come from, lands 18 s to minutes late or never; the game's own
//! entities hold all of it within a second of the KO (measured; see
//! `docs/re-game-end-signal.md` on the research branch).
//!
//! How it finds things, with nothing game-specific hard-coded: the UE5
//! FNamePool (block 0 starts "None", "ByteProperty") and GUObjectArray
//! (a `{items**, num, max, num_chunks, max_chunks}` global) are found by
//! shape; the classes `RivalsPlayerEntity` / `RivalsGameStateEntity` and each
//! field's offset are then looked up by name through the reflection data.
//! Only the engine's own member offsets below are fixed; they change with an
//! engine upgrade, not a game patch, and a mismatch fails as "not found".
//!
//! A result is taken when a player's `MatchHistory` grows (the game resets
//! the set state ~16 s after a set ends, so it can't be read later).

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use crate::now_sec;
use crate::replay_decode::timeline::{CharFrame, Fighter, Frame, Timeline};

// ------------------------------------------------------------------ results

#[derive(Debug, Clone, PartialEq)]
pub struct LivePlayer {
    pub tag: String,
    /// Online account name; empty for local players.
    pub display_name: String,
    pub steam_id: String,
    /// Save-style character code ("Fle"), from `SelectedPalette`.
    pub char_code: String,
    /// SnapNet entity index; slot = entity_index - 1 in every game checked.
    pub entity_index: Option<i64>,
    pub is_cpu: bool,
    /// This game's result (the last `MatchHistory` entry).
    pub won: bool,
    /// Set wins after this game.
    pub wins: i64,
    /// Games in the set so far, this one included.
    pub games: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LiveGame {
    /// Wall-clock epoch the KO was seen.
    pub at: i64,
    pub players: Vec<LivePlayer>,
    pub tourney: Option<bool>,
    pub wins_required: Option<i64>,
}

impl LiveGame {
    pub fn online(&self) -> bool {
        self.players.iter().any(|p| !p.display_name.is_empty())
    }
}

// ------------------------------------------------------------------ detection

/// One poll's view of a player entity.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PlayerSnap {
    pub entity_index: Option<i64>,
    pub tag: String,
    pub display_name: String,
    pub steam_id: String,
    pub palette: String,
    pub is_cpu: bool,
    pub wins: i64,
    pub history: Vec<bool>,
}

impl PlayerSnap {
    fn key(&self) -> (Option<i64>, String, String) {
        (self.entity_index, self.tag.clone(), self.steam_id.clone())
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct GameSnap {
    pub tourney: Option<bool>,
    pub wins_required: Option<i64>,
}

/// Turns successive polls into one [`LiveGame`] per game end. A player seen
/// for the first time (attach, or new entities after a map load) only sets a
/// baseline; a game is emitted when a known player's history grows, once
/// every player has caught up (both are appended at the KO) or after a short
/// grace.
#[derive(Default)]
pub struct Tracker {
    seen: HashMap<(Option<i64>, String, String), usize>,
    grown_at: Option<Instant>,
}

impl Tracker {
    const GRACE: Duration = Duration::from_millis(1500);

    pub fn observe(&mut self, players: &[PlayerSnap], game: &GameSnap, now: Instant) -> Option<LiveGame> {
        let players: Vec<&PlayerSnap> = {
            // the same entity briefly exists twice while a map loads
            let mut uniq: Vec<&PlayerSnap> = Vec::new();
            for p in players {
                if !uniq.iter().any(|q| q.key() == p.key()) {
                    uniq.push(p);
                }
            }
            uniq
        };
        let grew = players
            .iter()
            .any(|p| self.seen.get(&p.key()).is_some_and(|n| p.history.len() > *n));
        if !grew {
            self.grown_at = None;
            for p in &players {
                self.seen.insert(p.key(), p.history.len());
            }
            // forget entities that are gone (freed on a map change)
            self.seen.retain(|k, _| players.iter().any(|p| &p.key() == k));
            return None;
        }
        let since = *self.grown_at.get_or_insert(now);
        let top = players.iter().map(|p| p.history.len()).max().unwrap_or(0);
        let all_caught_up = players.iter().all(|p| p.history.len() == top);
        if !all_caught_up && now.duration_since(since) < Self::GRACE {
            return None;
        }
        self.grown_at = None;
        for p in &players {
            self.seen.insert(p.key(), p.history.len());
        }
        let out: Vec<LivePlayer> = players
            .iter()
            .filter(|p| !p.history.is_empty())
            .map(|p| LivePlayer {
                tag: p.tag.clone(),
                display_name: p.display_name.clone(),
                steam_id: p.steam_id.clone(),
                char_code: palette_char(&p.palette),
                entity_index: p.entity_index,
                is_cpu: p.is_cpu,
                won: *p.history.last().unwrap(),
                wins: p.wins,
                games: p.history.len(),
            })
            .collect();
        let winners = out.iter().filter(|p| p.won).count();
        if out.len() != 2 || winners != 1 {
            return None; // not a clean 1v1 result: leave it to the save/replay
        }
        Some(LiveGame {
            at: now_sec(),
            players: out,
            tourney: game.tourney,
            wins_required: game.wins_required,
        })
    }
}

/// `"CS_Bur_Collie_Red"` -> `"Bur"`.
pub fn palette_char(p: &str) -> String {
    p.split('_').nth(1).unwrap_or_default().to_string()
}

// ------------------------------------------------------------------ process memory

#[derive(Debug, Clone, Copy)]
struct Region {
    base: u64,
    size: u64,
    in_image: bool,
}

trait Proc {
    fn read(&self, addr: u64, buf: &mut [u8]) -> bool;
    /// Committed, writable regions.
    fn rw_regions(&self) -> Vec<Region>;
}

const EXE: &str = "Rivals2-Win64-Shipping.exe";

#[cfg(target_os = "linux")]
mod sys {
    use super::{Proc, Region, EXE};
    use std::fs::File;
    use std::os::unix::fs::FileExt;

    pub struct P {
        f: File,
        pid: u32,
        image: (u64, u64),
    }

    pub fn find_game() -> Option<u32> {
        std::fs::read_dir("/proc").ok()?.flatten().find_map(|e| {
            let pid: u32 = e.file_name().to_str()?.parse().ok()?;
            let cmd = std::fs::read(e.path().join("cmdline")).ok()?;
            let exe = cmd.split(|&c| c == 0).next()?;
            exe.ends_with(EXE.as_bytes()).then_some(pid)
        })
    }

    fn maps(pid: u32) -> Vec<(u64, u64, String, String)> {
        let text = std::fs::read_to_string(format!("/proc/{pid}/maps")).unwrap_or_default();
        text.lines()
            .filter_map(|l| {
                let mut it = l.splitn(6, ' ');
                let (a, b) = it.next()?.split_once('-')?;
                let perm = it.next()?.to_string();
                let name = it.nth(3).unwrap_or("").trim().to_string();
                Some((u64::from_str_radix(a, 16).ok()?, u64::from_str_radix(b, 16).ok()?, perm, name))
            })
            .collect()
    }

    pub fn open(pid: u32) -> Option<P> {
        let f = File::open(format!("/proc/{pid}/mem")).ok()?;
        let m = maps(pid);
        let exe: Vec<_> = m.iter().filter(|x| x.3.ends_with(EXE)).collect();
        let base = exe.first()?.0;
        let mapped_end = exe.iter().map(|x| x.1).max()?;
        // Wine may map only the headers from the file and the sections as
        // anonymous memory (seen from the Dec 2026 build on), so the extent
        // comes from the PE header's SizeOfImage when that's larger.
        let image = (base, mapped_end.max(base + pe_image_size(&f, base).unwrap_or(0)));
        Some(P { f, pid, image })
    }

    /// `SizeOfImage` from the PE optional header at `base`.
    fn pe_image_size(f: &File, base: u64) -> Option<u64> {
        let mut h = [0u8; 0x400];
        f.read_exact_at(&mut h, base).ok()?;
        if &h[..2] != b"MZ" {
            return None;
        }
        let pe = u32::from_le_bytes(h[0x3c..0x40].try_into().ok()?) as usize;
        if pe + 0x54 > h.len() || &h[pe..pe + 4] != b"PE\0\0" {
            return None;
        }
        let size = u32::from_le_bytes(h[pe + 0x50..pe + 0x54].try_into().ok()?) as u64;
        (size <= 1 << 31).then_some(size)
    }

    impl P {
        pub fn alive(&self) -> bool {
            std::path::Path::new(&format!("/proc/{}", self.pid)).exists()
        }
    }

    impl Proc for P {
        fn read(&self, addr: u64, buf: &mut [u8]) -> bool {
            self.f.read_exact_at(buf, addr).is_ok()
        }
        fn rw_regions(&self) -> Vec<Region> {
            maps(self.pid)
                .into_iter()
                .filter(|(a, b, perm, _)| perm.starts_with("rw") && b - a <= 1 << 31)
                .map(|(a, b, _, _)| Region {
                    base: a,
                    size: b - a,
                    in_image: a >= self.image.0 && a < self.image.1,
                })
                .collect()
        }
    }
}

#[cfg(windows)]
mod sys {
    //! Same walk through `ReadProcessMemory` (needs only PROCESS_VM_READ on
    //! a same-user process; no admin).
    use super::{Proc, Region, EXE};
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, STILL_ACTIVE};
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Module32FirstW, Process32FirstW, Process32NextW, MODULEENTRY32W,
        PROCESSENTRY32W, TH32CS_SNAPMODULE, TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Memory::{
        VirtualQueryEx, MEMORY_BASIC_INFORMATION, MEM_COMMIT, PAGE_EXECUTE_READWRITE, PAGE_READWRITE,
        PAGE_WRITECOPY,
    };
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
    };

    pub struct P {
        h: HANDLE,
        image: (u64, u64),
    }

    // SAFETY: the handle is only used for reads and closed once, on drop.
    unsafe impl Send for P {}

    impl Drop for P {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.h) };
        }
    }

    fn wide_eq(w: &[u16], s: &str) -> bool {
        let n = w.iter().position(|&c| c == 0).unwrap_or(w.len());
        String::from_utf16_lossy(&w[..n]).eq_ignore_ascii_case(s)
    }

    pub fn find_game() -> Option<u32> {
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap == INVALID_HANDLE_VALUE {
                return None;
            }
            let mut e: PROCESSENTRY32W = std::mem::zeroed();
            e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut found = None;
            if Process32FirstW(snap, &mut e) != 0 {
                loop {
                    if wide_eq(&e.szExeFile, EXE) {
                        found = Some(e.th32ProcessID);
                        break;
                    }
                    if Process32NextW(snap, &mut e) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snap);
            found
        }
    }

    pub fn open(pid: u32) -> Option<P> {
        unsafe {
            let h = OpenProcess(PROCESS_VM_READ | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return None;
            }
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE, pid);
            let mut image = None;
            if snap != INVALID_HANDLE_VALUE {
                let mut m: MODULEENTRY32W = std::mem::zeroed();
                m.dwSize = std::mem::size_of::<MODULEENTRY32W>() as u32;
                if Module32FirstW(snap, &mut m) != 0 {
                    // the first module is the exe itself
                    let base = m.modBaseAddr as u64;
                    image = Some((base, base + m.modBaseSize as u64));
                }
                CloseHandle(snap);
            }
            match image {
                Some(image) => Some(P { h, image }),
                None => {
                    CloseHandle(h);
                    None
                }
            }
        }
    }

    impl P {
        pub fn alive(&self) -> bool {
            let mut code = 0u32;
            unsafe { GetExitCodeProcess(self.h, &mut code) != 0 && code == STILL_ACTIVE as u32 }
        }
    }

    impl Proc for P {
        fn read(&self, addr: u64, buf: &mut [u8]) -> bool {
            let mut n = 0usize;
            unsafe {
                ReadProcessMemory(self.h, addr as *const _, buf.as_mut_ptr() as *mut _, buf.len(), &mut n) != 0
                    && n == buf.len()
            }
        }
        fn rw_regions(&self) -> Vec<Region> {
            let mut out = Vec::new();
            let mut addr: u64 = 0;
            unsafe {
                loop {
                    let mut mbi: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
                    let got = VirtualQueryEx(
                        self.h,
                        addr as *const _,
                        &mut mbi,
                        std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
                    );
                    if got == 0 {
                        break;
                    }
                    let base = mbi.BaseAddress as u64;
                    let size = mbi.RegionSize as u64;
                    let rw = mbi.Protect & (PAGE_READWRITE | PAGE_WRITECOPY | PAGE_EXECUTE_READWRITE) != 0;
                    if mbi.State == MEM_COMMIT && rw && size <= 1 << 31 {
                        out.push(Region { base, size, in_image: base >= self.image.0 && base < self.image.1 });
                    }
                    addr = base + size;
                    if size == 0 || addr >= 0x7FFF_FFFF_0000 {
                        break;
                    }
                }
            }
            out
        }
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
mod sys {
    use super::{Proc, Region};
    pub struct P;
    pub fn find_game() -> Option<u32> {
        None
    }
    pub fn open(_pid: u32) -> Option<P> {
        None
    }
    impl P {
        pub fn alive(&self) -> bool {
            false
        }
    }
    impl Proc for P {
        fn read(&self, _a: u64, _b: &mut [u8]) -> bool {
            false
        }
        fn rw_regions(&self) -> Vec<Region> {
            Vec::new()
        }
    }
}

// ------------------------------------------------------------------ UE5 reflection walk

// UE5 layout as shipped in Rivals 2 (engine-level, not game-level).
const OBJ_INDEX: u64 = 0x0C;
const OBJ_CLASS: u64 = 0x10;
const OBJ_NAME: u64 = 0x18;
const OBJ_OUTER: u64 = 0x20;
const STRUCT_SUPER: u64 = 0x40;
const STRUCT_CHILD_PROPS: u64 = 0x50;
const FIELD_CLASS: u64 = 0x08;
const FIELDCLASS_NAME: u64 = 0x08;
const FIELD_OWNER: u64 = 0x10;
const FIELD_NEXT: u64 = 0x18;
const FIELD_NAME: u64 = 0x20;
const PROP_ELEMENT_SIZE: u64 = 0x34;
const PROP_OFFSET: u64 = 0x44;
const PROP_STRUCT_OR_INNER: u64 = 0x70;
const ITEM_SIZE: u64 = 0x18;
const ITEM_OBJECT: u64 = 0x08;

struct Mem<P: Proc> {
    p: P,
}

impl<P: Proc> Mem<P> {
    fn bytes(&self, a: u64, n: usize) -> Option<Vec<u8>> {
        let mut b = vec![0; n];
        self.p.read(a, &mut b).then_some(b)
    }
    fn u64(&self, a: u64) -> u64 {
        let mut b = [0u8; 8];
        if self.p.read(a, &mut b) { u64::from_le_bytes(b) } else { 0 }
    }
    fn i32(&self, a: u64) -> i32 {
        let mut b = [0u8; 4];
        if self.p.read(a, &mut b) { i32::from_le_bytes(b) } else { 0 }
    }
    fn u32(&self, a: u64) -> u32 {
        self.i32(a) as u32
    }
    fn u8(&self, a: u64) -> u8 {
        let mut b = [0u8; 1];
        if self.p.read(a, &mut b) { b[0] } else { 0 }
    }
    fn fstring(&self, a: u64) -> String {
        let (data, n) = (self.u64(a), self.i32(a + 8));
        if data == 0 || !(1..=1024).contains(&n) {
            return String::new();
        }
        let b = self.bytes(data, n as usize * 2).unwrap_or_default();
        let w: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        String::from_utf16_lossy(&w).trim_end_matches('\0').to_string()
    }
    /// Read a region in pieces (one huge read can fail on a hole).
    fn region(&self, r: &Region) -> Vec<(u64, Vec<u8>)> {
        const STEP: u64 = 1 << 24;
        let mut out = Vec::new();
        let mut a = r.base;
        while a < r.base + r.size {
            let n = STEP.min(r.base + r.size - a);
            if let Some(b) = self.bytes(a, n as usize) {
                out.push((a, b));
            }
            a += n;
        }
        out
    }
}

fn find_name_pool<P: Proc>(m: &Mem<P>, regions: &[Region]) -> Option<u64> {
    let mut block0 = None;
    'outer: for r in regions {
        for (base, b) in m.region(r) {
            let mut i = 0;
            while let Some(p) = b[i..].windows(4).position(|w| w == b"None") {
                let at = i + p;
                if at >= 2 && at + 18 <= b.len() && &b[at + 6..at + 18] == b"ByteProperty" {
                    let h = u16::from_le_bytes([b[at - 2], b[at - 1]]);
                    if h >> 6 == 4 {
                        block0 = Some(base + at as u64 - 2);
                        break 'outer;
                    }
                }
                i = at + 1;
            }
        }
    }
    let needle = block0?.to_le_bytes();
    for r in regions.iter().filter(|r| r.in_image) {
        for (base, b) in m.region(r) {
            if let Some(i) = b.chunks_exact(8).position(|c| c == needle) {
                return Some(base + i as u64 * 8 - 0x10);
            }
        }
    }
    None
}

fn find_object_array<P: Proc>(m: &Mem<P>, regions: &[Region]) -> Option<u64> {
    for r in regions.iter().filter(|r| r.in_image) {
        for (base, b) in m.region(r) {
            for off in (0..b.len().saturating_sub(0x18)).step_by(8) {
                let v = |k: usize| i32::from_le_bytes(b[off + k..off + k + 4].try_into().unwrap());
                let (num, max, nc, mc) = (v(8), v(12), v(16), v(20));
                if (0x10000..=1 << 25).contains(&max)
                    && num > 0x8000
                    && num <= max
                    && (mc == max / 0x10000 || mc == max / 0x10000 + 1)
                    && nc == (num + 0xFFFF) / 0x10000
                {
                    return Some(base + off as u64);
                }
            }
        }
    }
    None
}

#[derive(Clone)]
struct Prop {
    name: String,
    class: String,
    offset: u64,
    ptr: u64,
}

struct Ue<P: Proc> {
    m: Mem<P>,
    pool: u64,
    objects: u64,
    names: std::cell::RefCell<HashMap<u32, String>>,
    props: std::cell::RefCell<HashMap<u64, Vec<Prop>>>,
}

impl<P: Proc> Ue<P> {
    fn name(&self, idx: u32) -> String {
        if let Some(s) = self.names.borrow().get(&idx) {
            return s.clone();
        }
        let block = self.m.u64(self.pool + 0x10 + (idx >> 16) as u64 * 8);
        let entry = block + (idx & 0xFFFF) as u64 * 2;
        let h = self.m.bytes(entry, 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
        let (len, wide) = ((h >> 6) as usize, h & 1 == 1);
        let s = if wide {
            let b = self.m.bytes(entry + 2, len * 2).unwrap_or_default();
            let w: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            String::from_utf16_lossy(&w)
        } else {
            self.m.bytes(entry + 2, len).map(|b| b.iter().map(|&c| c as char).collect()).unwrap_or_default()
        };
        self.names.borrow_mut().insert(idx, s.clone());
        s
    }
    fn obj_name(&self, o: u64) -> String {
        self.name(self.m.u32(o + OBJ_NAME))
    }
    fn objects(&self) -> Vec<u64> {
        let chunks = self.m.u64(self.objects);
        let num = self.m.i32(self.objects + 8).max(0) as u64;
        let mut out = Vec::with_capacity(num as usize);
        for c in 0..num.div_ceil(0x10000) {
            let chunk = self.m.u64(chunks + c * 8);
            let n = (num - c * 0x10000).min(0x10000);
            let Some(raw) = self.m.bytes(chunk, (n * ITEM_SIZE) as usize) else { continue };
            for k in 0..n as usize {
                let at = k * ITEM_SIZE as usize + ITEM_OBJECT as usize;
                let o = u64::from_le_bytes(raw[at..at + 8].try_into().unwrap());
                if o != 0 {
                    out.push(o);
                }
            }
        }
        out
    }
    /// Still registered at its own index (not freed by a map change).
    fn alive(&self, o: u64) -> bool {
        let idx = self.m.i32(o + OBJ_INDEX);
        if idx < 0 || idx >= self.m.i32(self.objects + 8) {
            return false;
        }
        let chunk = self.m.u64(self.m.u64(self.objects) + (idx as u64 >> 16) * 8);
        self.m.u64(chunk + (idx as u64 & 0xFFFF) * ITEM_SIZE + ITEM_OBJECT) == o
    }
    /// A struct's properties, its supers' included (cached: classes are permanent).
    fn props(&self, st: u64) -> Vec<Prop> {
        if let Some(p) = self.props.borrow().get(&st) {
            return p.clone();
        }
        let mut out = vec![];
        let mut s = st;
        let mut guard = 0;
        while s != 0 && guard < 32 {
            let mut p = self.m.u64(s + STRUCT_CHILD_PROPS);
            let mut n = 0;
            while p != 0 && n < 4096 {
                out.push(Prop {
                    name: self.name(self.m.u32(p + FIELD_NAME)),
                    class: self.name(self.m.u32(self.m.u64(p + FIELD_CLASS) + FIELDCLASS_NAME)),
                    offset: self.m.i32(p + PROP_OFFSET) as u64,
                    ptr: p,
                });
                p = self.m.u64(p + FIELD_NEXT);
                n += 1;
            }
            s = self.m.u64(s + STRUCT_SUPER);
            guard += 1;
        }
        self.props.borrow_mut().insert(st, out.clone());
        out
    }
    fn read(&self, a: u64, prop: &Prop, depth: u32) -> serde_json::Value {
        use serde_json::{json, Value};
        match prop.class.as_str() {
            "StrProperty" => json!(self.m.fstring(a)),
            "IntProperty" => json!(self.m.i32(a)),
            "BoolProperty" | "ByteProperty" | "EnumProperty" => json!(self.m.u8(a)),
            "NameProperty" => json!(self.name(self.m.u32(a))),
            "ArrayProperty" if depth <= 3 => {
                let Some(inner) = (0..4)
                    .map(|k| self.m.u64(prop.ptr + PROP_STRUCT_OR_INNER + k * 8))
                    .find(|&c| c != 0 && self.m.u64(c + FIELD_OWNER) & !1 == prop.ptr)
                else {
                    return Value::Null;
                };
                let inner = Prop {
                    name: String::new(),
                    class: self.name(self.m.u32(self.m.u64(inner + FIELD_CLASS) + FIELDCLASS_NAME)),
                    offset: 0,
                    ptr: inner,
                };
                let (data, n) = (self.m.u64(a), self.m.i32(a + 8));
                let size = self.m.i32(inner.ptr + PROP_ELEMENT_SIZE) as u64;
                if !(0..=64).contains(&n) {
                    return Value::Null;
                }
                Value::Array((0..n as u64).map(|i| self.read(data + i * size, &inner, depth + 1)).collect())
            }
            "StructProperty" if depth <= 3 => {
                let st = self.m.u64(prop.ptr + PROP_STRUCT_OR_INNER);
                let fields = self.props(st);
                if self.obj_name(st).starts_with("SnapNetProperty") {
                    if let Some(v) = fields.iter().find(|f| f.name == "Value") {
                        return self.read(a + v.offset, v, depth + 1);
                    }
                }
                let mut obj = serde_json::Map::new();
                for f in &fields {
                    if matches!(f.class.as_str(), "StrProperty" | "IntProperty" | "BoolProperty" | "ByteProperty"
                        | "EnumProperty" | "NameProperty" | "StructProperty")
                    {
                        obj.insert(f.name.clone(), self.read(a + f.offset, f, depth + 1));
                    }
                }
                Value::Object(obj)
            }
            _ => Value::Null,
        }
    }
    fn fields(&self, o: u64, want: &[&str]) -> serde_json::Map<String, serde_json::Value> {
        let props = self.props(self.m.u64(o + OBJ_CLASS));
        let mut obj = serde_json::Map::new();
        for w in want {
            if let Some(p) = props.iter().find(|f| f.name == *w) {
                obj.insert(p.name.clone(), self.read(o + p.offset, p, 0));
            }
        }
        obj
    }
}

const PLAYER_FIELDS: &[&str] =
    &["DisplayName", "PlayerTagName", "SteamId", "bIsCpu", "SelectedPalette", "Wins", "MatchHistory"];
const GAME_FIELDS: &[&str] = &["TourneyModeEnabled", "WinsRequired", "CurrentSessionState"];

/// The game process, attached and resolved.
struct Attached {
    ue: Ue<sys::P>,
    player_class: u64,
    game_class: u64,
    component_class: Option<u64>,
    cache: Vec<u64>,
    cache_at: Option<Instant>,
    /// In-game frame sampling (None if this build's fighters weren't found).
    sampler: Option<FrameSampler>,
    /// From the last snapshot: (player entity object, entity index, tag), and
    /// the game state entity.
    players: Vec<(u64, i64, String)>,
    game_obj: Option<u64>,
}

impl Attached {
    fn attach(stats: &Arc<Mutex<Option<LiveStats>>>) -> Result<Attached, String> {
        let pid = sys::find_game().ok_or("Rivals 2 is not running")?;
        let p = sys::open(pid).ok_or("could not open the game process for reading")?;
        let m = Mem { p };
        let regions = m.p.rw_regions();
        let pool = find_name_pool(&m, &regions).ok_or("the game's name table was not found (engine changed?)")?;
        let objects = find_object_array(&m, &regions).ok_or("the game's object table was not found (engine changed?)")?;
        let ue = Ue { m, pool, objects, names: Default::default(), props: Default::default() };
        let all = ue.objects();
        let class_of = |n: &str| {
            all.iter().copied().find(|&o| ue.obj_name(o) == n && ue.obj_name(ue.m.u64(o + OBJ_CLASS)) == "Class")
        };
        let player_class = class_of("RivalsPlayerEntity").ok_or("player entity class not found")?;
        let game_class = class_of("RivalsGameStateEntity").ok_or("game state class not found")?;
        let component_class = class_of("RivalsEntityComponent");
        let sampler = FrameSampler::new(&ue, game_class, player_class, stats);
        Ok(Attached {
            ue,
            player_class,
            game_class,
            component_class,
            cache: Vec::new(),
            cache_at: None,
            sampler,
            players: Vec::new(),
            game_obj: None,
        })
    }

    fn alive(&self) -> bool {
        self.ue.m.p.alive()
    }

    fn snapshot(&mut self) -> (Vec<PlayerSnap>, GameSnap) {
        let ue = &self.ue;
        // (not mid-game: the scan would stall frame sampling, and the
        // entities don't change until the map does)
        let stale = self.cache.iter().any(|&o| !ue.alive(o)) || self.cache.is_empty();
        if self.cache_at.is_none_or(|t| t.elapsed() > Duration::from_secs(3)) && (!self.in_game() || stale) {
            let classes = [Some(self.player_class), Some(self.game_class), self.component_class];
            self.cache = ue
                .objects()
                .into_iter()
                .filter(|&o| classes.contains(&Some(ue.m.u64(o + OBJ_CLASS))) && !ue.obj_name(o).starts_with("Default__"))
                .collect();
            self.cache_at = Some(Instant::now());
        }
        let of = |c: u64| -> Vec<u64> {
            self.cache.iter().copied().filter(|&o| ue.alive(o) && ue.m.u64(o + OBJ_CLASS) == c).collect()
        };
        let entity_index: HashMap<u64, i64> = self
            .component_class
            .map(|cc| {
                of(cc)
                    .into_iter()
                    .filter_map(|c| {
                        let v = ue.fields(c, &["EntityIndex"]).remove("EntityIndex")?.as_i64()?;
                        Some((ue.m.u64(c + OBJ_OUTER), v))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let s = |v: &serde_json::Map<String, serde_json::Value>, k: &str| {
            v.get(k).and_then(|x| x.as_str()).unwrap_or_default().to_string()
        };
        let i = |v: &serde_json::Map<String, serde_json::Value>, k: &str| v.get(k).and_then(|x| x.as_i64());
        let player_objs = of(self.player_class);
        let players: Vec<PlayerSnap> = player_objs
            .iter()
            .map(|&o| {
                let v = ue.fields(o, PLAYER_FIELDS);
                PlayerSnap {
                    entity_index: entity_index.get(&o).copied(),
                    tag: s(&v, "PlayerTagName"),
                    display_name: s(&v, "DisplayName"),
                    steam_id: s(&v, "SteamId"),
                    palette: s(&v, "SelectedPalette"),
                    is_cpu: i(&v, "bIsCpu").unwrap_or(0) != 0,
                    wins: i(&v, "Wins").unwrap_or(0),
                    history: v
                        .get("MatchHistory")
                        .and_then(|h| h.as_array())
                        .map(|a| {
                            a.iter()
                                .filter_map(|m| m.get("bMatchVictory").and_then(|b| b.as_i64()).map(|b| b != 0))
                                .collect()
                        })
                        .unwrap_or_default(),
                }
            })
            .collect();
        // duplicates while a map loads: the one furthest along
        let game_best = of(self.game_class)
            .into_iter()
            .map(|o| (o, ue.fields(o, GAME_FIELDS)))
            .max_by_key(|(_, v)| i(v, "CurrentSessionState").unwrap_or(0));
        let game_obj = game_best.as_ref().map(|(o, _)| *o);
        let game = game_best
            .map(|(_, v)| GameSnap {
                tourney: i(&v, "TourneyModeEnabled").map(|x| x != 0),
                wins_required: i(&v, "WinsRequired"),
            })
            .unwrap_or_default();
        self.players = player_objs
            .iter()
            .zip(&players)
            .filter_map(|(&o, p)| Some((o, p.entity_index?, p.tag.clone())))
            .collect();
        self.game_obj = game_obj;
        (players, game)
    }

    /// Sample the fighters if a game is on (see [`FrameSampler`]).
    fn sample(&mut self) {
        if let Some(s) = self.sampler.as_mut() {
            s.poll(&self.ue, self.game_obj, &self.players);
        }
    }

    fn in_game(&self) -> bool {
        self.sampler.as_ref().is_some_and(|s| s.recording)
    }
}

// ------------------------------------------------------------------ live frames (in-game stats)
//
// While a game is on, the fighters' own entities are sampled every gameplay
// frame into the same `Timeline` a replay decodes to (the replay is a record
// of these very entities), and `replay_review::analyze` runs over it every
// second, on a thread of its own (see `GameStats`): openings, neutral wins and damage per opening mean exactly what the
// replay review means by them.

/// How a field's bytes read.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    I32,
    U8,
    F32,
    Vec2,
    Vec3,
    SoftPath,
}

/// A field resolved to its offset from the start of the object.
#[derive(Clone, Copy, Debug)]
struct Leaf {
    off: u64,
    kind: Kind,
    /// Element size, for fixed arrays (`JoystickHistory`).
    stride: u64,
}

impl<P: Proc> Ue<P> {
    fn struct_of(&self, p: &Prop) -> u64 {
        self.m.u64(p.ptr + PROP_STRUCT_OR_INNER)
    }
    /// `"HitData.LastHitboxData.LastHitboxPlayerIndex"` from struct `st`,
    /// SnapNet `Value` / `EntityIndex` wrappers unwrapped.
    fn leaf(&self, st: u64, path: &str) -> Option<Leaf> {
        let segs: Vec<&str> = path.split('.').collect();
        let (mut cur, mut off) = (st, 0u64);
        for (k, seg) in segs.iter().enumerate() {
            let p = self.props(cur).into_iter().find(|f| f.name == *seg)?;
            off += p.offset;
            if k + 1 < segs.len() {
                if p.class != "StructProperty" {
                    return None;
                }
                cur = self.struct_of(&p);
                continue;
            }
            let stride = self.m.i32(p.ptr + PROP_ELEMENT_SIZE).max(0) as u64;
            let (o, kind) = self.value_kind(&p, 0)?;
            return Some(Leaf { off: off + o, kind, stride });
        }
        None
    }
    fn value_kind(&self, p: &Prop, depth: u32) -> Option<(u64, Kind)> {
        match p.class.as_str() {
            "IntProperty" => Some((0, Kind::I32)),
            "BoolProperty" | "ByteProperty" | "EnumProperty" => Some((0, Kind::U8)),
            "FloatProperty" => Some((0, Kind::F32)),
            "StructProperty" if depth < 3 => {
                let st = self.struct_of(p);
                match self.obj_name(st).as_str() {
                    "Vector2D" => Some((0, Kind::Vec2)),
                    "Vector" => Some((0, Kind::Vec3)),
                    "SoftObjectPath" => Some((0, Kind::SoftPath)),
                    s if s.starts_with("SnapNetProperty") => {
                        let fields = self.props(st);
                        let v = fields
                            .iter()
                            .find(|f| f.name == "EntityIndex")
                            .or_else(|| fields.iter().find(|f| f.name == "Value"))?;
                        let (o, k) = self.value_kind(v, depth + 1)?;
                        Some((v.offset + o, k))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }
    fn class_named(&self, all: &[u64], n: &str) -> Option<u64> {
        all.iter().copied().find(|&o| self.obj_name(o) == n && self.obj_name(self.m.u64(o + OBJ_CLASS)) == "Class")
    }
}

/// An object's bytes, read once per frame.
struct Buf(Vec<u8>);

impl Buf {
    fn at<const N: usize>(&self, o: u64) -> [u8; N] {
        let o = o as usize;
        self.0.get(o..o + N).and_then(|s| s.try_into().ok()).unwrap_or([0; N])
    }
    fn i(&self, l: Option<Leaf>) -> i64 {
        self.i_at(l, 0)
    }
    fn i_at(&self, l: Option<Leaf>, idx: u64) -> i64 {
        let Some(l) = l else { return 0 };
        let o = l.off + idx * l.stride;
        match l.kind {
            Kind::I32 => i32::from_le_bytes(self.at(o)) as i64,
            Kind::U8 => self.at::<1>(o)[0] as i64,
            Kind::F32 => f32::from_le_bytes(self.at(o)) as i64,
            _ => 0,
        }
    }
    fn opt_i(&self, l: Option<Leaf>) -> Option<i64> {
        l.map(|_| self.i(l))
    }
    fn f(&self, l: Option<Leaf>) -> f64 {
        match l {
            Some(Leaf { kind: Kind::F32, off, .. }) => f32::from_le_bytes(self.at(off)) as f64,
            _ => self.i(l) as f64,
        }
    }
    fn v2_at(&self, l: Option<Leaf>, idx: u64) -> (f64, f64) {
        let Some(l) = l else { return (0.0, 0.0) };
        let o = l.off + idx * l.stride;
        (f64::from_le_bytes(self.at(o)), f64::from_le_bytes(self.at(o + 8)))
    }
    fn v2(&self, l: Option<Leaf>) -> (f64, f64) {
        self.v2_at(l, 0)
    }
    fn u64(&self, o: u64) -> u64 {
        u64::from_le_bytes(self.at(o))
    }
}

/// Every field a [`CharFrame`] is built from, on the character entity.
struct CharLayout {
    size: u64,
    root: Option<u64>,
    component: Option<u64>,
    rel_loc: Option<Leaf>,
    entity_index: Option<Leaf>,
    player_entity: Option<Leaf>,
    velocity: Option<Leaf>,
    knockback: Option<Leaf>,
    damage: Option<Leaf>,
    state: Option<Leaf>,
    state_timer: Option<Leaf>,
    anim: Option<Leaf>,
    window: Option<Leaf>,
    window_timer: Option<Leaf>,
    grounded: Option<Leaf>,
    facing: Option<Leaf>,
    hitstun: Option<Leaf>,
    hitpause: Option<Leaf>,
    di_angle: Option<Leaf>,
    last_hit_by: Option<Leaf>,
    last_hit_damage: Option<Leaf>,
    last_hit_attack: Option<Leaf>,
    last_hit_host: Option<Leaf>,
    dup_attack: Option<Leaf>,
    shield_hp: Option<Leaf>,
    intangible: Option<Leaf>,
    invulnerable: Option<Leaf>,
    inputs_down: Option<Leaf>,
    joy_index: Option<Leaf>,
    joy_history: Option<Leaf>,
    landing_lag: Option<Leaf>,
}

impl CharLayout {
    fn resolve<P: Proc>(ue: &Ue<P>, all: &[u64], char_class: u64) -> Option<CharLayout> {
        let l = |p: &str| ue.leaf(char_class, p);
        let obj = |n: &str| ue.props(char_class).into_iter().find(|f| f.name == n).map(|f| f.offset);
        let scene = ue.class_named(all, "SceneComponent");
        let snap_comp = ue.class_named(all, "SnapNetEntityComponent");
        let mut c = CharLayout {
            size: 0,
            root: obj("RootSceneComponent"),
            component: obj("entityComponent"),
            rel_loc: scene.and_then(|s| ue.leaf(s, "RelativeLocation")),
            entity_index: snap_comp.and_then(|s| ue.leaf(s, "EntityIndex")),
            player_entity: l("PlayerEntityIndex"),
            velocity: l("Velocity"),
            knockback: l("KnockbackVelocity"),
            damage: l("HitData.Damage"),
            state: l("State"),
            state_timer: l("StateTimer"),
            anim: l("FrameStartAnimation"),
            window: l("Window"),
            window_timer: l("WindowTimer"),
            grounded: l("bGrounded"),
            facing: l("FacingDirection"),
            hitstun: l("HitData.HitstunDuration"),
            hitpause: l("HitpauseRemaining"),
            di_angle: l("HitpauseJoystickAngle"),
            last_hit_by: l("HitData.LastHitboxData.LastHitboxPlayerIndex"),
            last_hit_damage: l("HitData.LastHitboxData.LastHitboxDamage"),
            last_hit_attack: l("HitData.Attack"),
            last_hit_host: l("HitData.LastHitboxData.LastHitboxHostEntityIndex"),
            dup_attack: l("HitData.DuplicateAttackCount"),
            shield_hp: l("ShieldHP"),
            intangible: l("IntangibilityFrames"),
            invulnerable: l("InvulnerabilityFrames"),
            inputs_down: l("InputHistory.InputsDown"),
            joy_index: l("InputHistory.LatestJoystickIndex"),
            joy_history: l("InputHistory.JoystickHistory"),
            landing_lag: l("MovementData.LandingLagDuration"),
        };
        // the essentials; the rest read as 0 if a patch renamed them
        c.damage?;
        c.state?;
        c.player_entity?;
        let leaves = [
            c.velocity, c.knockback, c.damage, c.state, c.state_timer, c.anim, c.window, c.window_timer, c.grounded,
            c.facing, c.hitstun, c.hitpause, c.di_angle, c.last_hit_by, c.last_hit_damage, c.last_hit_attack,
            c.last_hit_host, c.dup_attack, c.shield_hp, c.intangible, c.invulnerable, c.inputs_down, c.joy_index,
            c.landing_lag, c.player_entity,
        ];
        let mut end = leaves.iter().flatten().map(|l| l.off + 0x20).max().unwrap_or(0);
        if let Some(j) = c.joy_history {
            end = end.max(j.off + j.stride * 8);
        }
        for o in [c.root, c.component].into_iter().flatten() {
            end = end.max(o + 8);
        }
        c.size = end;
        Some(c)
    }

    fn frame<P: Proc>(&self, ue: &Ue<P>, o: u64, stocks: Option<i64>) -> Option<(i64, CharFrame)> {
        let b = Buf(ue.m.bytes(o, self.size as usize)?);
        let (x, y) = match (self.root, self.rel_loc) {
            (Some(r), Some(l)) => {
                let rc = b.u64(r);
                let v = ue.m.bytes(rc + l.off, 24).unwrap_or_default();
                let d = |k: usize| v.get(k..k + 8).map_or(0.0, |s| f64::from_le_bytes(s.try_into().unwrap()));
                (d(0), d(16)) // UE X across the stage, Z up
            }
            _ => (0.0, 0.0),
        };
        let entity = match (self.component, self.entity_index) {
            (Some(c), Some(l)) => ue.m.i32(b.u64(c) + l.off) as i64,
            _ => -1,
        };
        let anim = match self.anim {
            Some(l) if l.kind == Kind::SoftPath => {
                let (pk, an) = (u32::from_le_bytes(b.at(l.off)), u32::from_le_bytes(b.at(l.off + 8)));
                if pk == 0 && an == 0 {
                    String::new()
                } else {
                    format!("{}.{}", ue.name(pk), ue.name(an))
                }
            }
            _ => String::new(),
        };
        let (vx, vy) = b.v2(self.velocity);
        let (kbx, kby) = b.v2(self.knockback);
        let ji = b.i(self.joy_index).clamp(0, 7) as u64;
        Some((
            b.i(self.player_entity),
            CharFrame {
                x,
                y,
                vx,
                vy,
                kbx,
                kby,
                damage: b.i(self.damage),
                stocks,
                state: b.i(self.state),
                state_timer: b.i(self.state_timer),
                anim,
                window: b.i(self.window),
                window_timer: b.i(self.window_timer),
                grounded: b.i(self.grounded) != 0,
                facing: b.i(self.facing),
                hitstun: b.i(self.hitstun),
                hitpause: b.i(self.hitpause),
                di_angle: b.opt_i(self.di_angle).unwrap_or(-1),
                last_hit_by: b.opt_i(self.last_hit_by).unwrap_or(-1),
                last_hit_damage: b.i(self.last_hit_damage),
                last_hit_attack: b.i(self.last_hit_attack),
                shield_hp: b.f(self.shield_hp),
                intangible: b.i(self.intangible),
                invulnerable: b.i(self.invulnerable),
                inputs_down: b.i(self.inputs_down),
                stick: b.v2_at(self.joy_history, ji),
                landing_lag: b.i(self.landing_lag),
                entity,
                last_hit_host: b.opt_i(self.last_hit_host).unwrap_or(-1),
                dup_attack: b.i(self.dup_attack).max(0),
            },
        ))
    }
}

/// One player's numbers for the current game, for the stream overlay.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct LivePlayerStats {
    pub slot: i64,
    pub tag: String,
    pub character: String,
    pub percent: i64,
    pub stocks: Option<i64>,
    pub openings: usize,
    /// Openings that started from neutral.
    pub neutral_wins: usize,
    pub damage_dealt: i64,
    pub damage_per_opening: f64,
    pub openings_per_kill: Option<f64>,
    pub kills: usize,
    pub hits: usize,
}

/// The game in progress (or the one that just ended), for the overlay.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct LiveStats {
    /// A game is being played right now.
    pub in_game: bool,
    pub gameplay_frame: i64,
    pub players: Vec<LivePlayerStats>,
}

impl LiveStats {
    pub fn from_timeline(t: &Timeline, tags: &HashMap<i64, String>, in_game: bool) -> LiveStats {
        let r = crate::replay_review::analyze(t, None);
        let last = t.frames.last();
        let players = t
            .fighters
            .iter()
            .map(|f| {
                let s = r.stats.get(&(f.slot as usize)).cloned().unwrap_or_default();
                let cur = last.and_then(|fr| fr.chars.get(f.slot as usize)).and_then(|c| c.as_ref());
                LivePlayerStats {
                    slot: f.slot,
                    tag: tags.get(&f.slot).cloned().unwrap_or_default(),
                    character: f.character.clone(),
                    percent: cur.map_or(0, |c| c.damage),
                    stocks: cur.and_then(|c| c.stocks),
                    openings: s.openings,
                    neutral_wins: r
                        .openings
                        .iter()
                        .filter(|o| o.attacker == f.slot as usize && o.phase == "neutral")
                        .count(),
                    damage_dealt: s.damage_dealt,
                    damage_per_opening: s.damage_per_opening,
                    openings_per_kill: s.openings_per_kill,
                    kills: s.kills,
                    hits: s.hits,
                }
            })
            .collect();
        LiveStats { in_game, gameplay_frame: last.map_or(-1, |f| f.gameplay_frame), players }
    }
}

/// `"Fleet_C"` / `"BP_Fleet_C"` -> `"fleet"`, as the replay names fighters.
fn fighter_name(class: &str) -> String {
    class.trim_end_matches("_C").trim_start_matches("BP_").to_lowercase()
}

/// The furthest back (frames) a rollback is taken to go; past that the
/// counter restarting means a new game.
const ROLLBACK_MAX: i64 = 600;

/// What the sampler saw, in order.
enum Seen {
    NewGame,
    Tags(HashMap<i64, String>),
    Fighter(Fighter),
    Frame(Frame),
    GameOver,
}

/// Builds the current game's timeline from what the sampler sends and keeps
/// the overlay's stats up to date, about once a second.
///
/// On its own thread because analysing a whole game takes longer than a frame
/// lasts (27-67 ms by the end of one), and a sampler that waited for it would
/// miss those frames.
struct GameStats {
    timeline: Option<Timeline>,
    tags: HashMap<i64, String>,
}

impl GameStats {
    const EVERY: Duration = Duration::from_secs(1);

    /// Runs until the sender is dropped (the game closed, or the reader).
    fn spawn(out: Arc<Mutex<Option<LiveStats>>>) -> mpsc::Sender<Seen> {
        let (tx, rx) = mpsc::channel();
        let _ = std::thread::Builder::new().name("live-stats".into()).spawn(move || {
            let mut game = GameStats { timeline: None, tags: HashMap::new() };
            let mut shown_at: Option<Instant> = None;
            let show = |s: Option<LiveStats>| {
                if s.is_some() {
                    *out.lock().unwrap() = s;
                }
            };
            while let Ok(first) = rx.recv() {
                // everything waiting, then at most one analysis
                for seen in std::iter::once(first).chain(rx.try_iter()) {
                    show(game.take(seen));
                }
                if shown_at.is_none_or(|t| t.elapsed() > Self::EVERY) {
                    if let Some(t) = game.timeline.as_ref().filter(|t| !t.frames.is_empty()) {
                        show(Some(LiveStats::from_timeline(t, &game.tags, true)));
                        shown_at = Some(Instant::now());
                    }
                }
            }
            // closed mid-game: don't leave the overlay showing one
            show(game.take(Seen::GameOver));
        });
        tx
    }

    /// Record one thing; the final stats when it ended a game.
    fn take(&mut self, seen: Seen) -> Option<LiveStats> {
        match seen {
            Seen::NewGame => {
                self.timeline = Some(Timeline {
                    protocol: "live".into(),
                    stage: String::new(),
                    tick_rate: 60,
                    fighters: Vec::new(),
                    frames: Vec::new(),
                    effects: Vec::new(),
                    attack_names: Vec::new(),
                    broken_chunks: 0,
                })
            }
            Seen::Tags(tags) => self.tags = tags,
            Seen::Fighter(f) => self.timeline.as_mut()?.fighters.push(f),
            Seen::Frame(frame) => {
                // a rollback's second copy of a frame replaces the first
                let frames = &mut self.timeline.as_mut()?.frames;
                match frames.binary_search_by_key(&frame.gameplay_frame, |f| f.gameplay_frame) {
                    Ok(i) => frames[i] = frame,
                    Err(i) => frames.insert(i, frame),
                }
            }
            Seen::GameOver => {
                let t = self.timeline.take()?;
                // research aid: RSR_LIVE_DEBUG=<dir> saves each game's live
                // timeline there, to compare with the replay's
                if let Some(dir) = std::env::var_os("RSR_LIVE_DEBUG") {
                    let path = std::path::Path::new(&dir).join(format!("live-timeline-{}.json", now_sec()));
                    let _ = std::fs::write(path, serde_json::to_vec(&t).unwrap_or_default());
                }
                return Some(LiveStats::from_timeline(&t, &self.tags, false));
            }
        }
        None
    }
}

/// Samples the fighters every gameplay frame while a game is on.
struct FrameSampler {
    layout: CharLayout,
    char_classes: HashMap<u64, bool>,
    char_base: u64,
    stocks: Option<Leaf>,
    player_comp: HashMap<u64, i64>,
    gameplay_frame: Option<Leaf>,
    session_state: Option<Leaf>,
    chars: Vec<u64>,
    chars_at: Option<Instant>,
    tags: HashMap<i64, String>,
    last_gf: i64,
    /// A game is on, and these slots' fighters have been seen in it.
    recording: bool,
    fighters: Vec<i64>,
    seen: mpsc::Sender<Seen>,
}

impl FrameSampler {
    fn new<P: Proc>(
        ue: &Ue<P>,
        game_class: u64,
        player_class: u64,
        stats: &Arc<Mutex<Option<LiveStats>>>,
    ) -> Option<FrameSampler> {
        let all = ue.objects();
        let char_base = ue.class_named(&all, "RivalsCharacterEntity")?;
        Some(FrameSampler {
            layout: CharLayout::resolve(ue, &all, char_base)?,
            char_classes: HashMap::new(),
            char_base,
            stocks: ue.leaf(player_class, "StocksRemaining"),
            player_comp: HashMap::new(),
            gameplay_frame: ue.leaf(game_class, "GameplaySession.GameplayFrame"),
            session_state: ue.leaf(game_class, "CurrentSessionState"),
            chars: Vec::new(),
            chars_at: None,
            tags: HashMap::new(),
            last_gf: -1,
            recording: false,
            fighters: Vec::new(),
            seen: GameStats::spawn(stats.clone()),
        })
    }

    fn is_char<P: Proc>(&mut self, ue: &Ue<P>, class: u64) -> bool {
        if let Some(&b) = self.char_classes.get(&class) {
            return b;
        }
        let mut s = class;
        let mut n = 0;
        let mut yes = false;
        while s != 0 && n < 16 {
            if s == self.char_base {
                yes = true;
                break;
            }
            s = ue.m.u64(s + STRUCT_SUPER);
            n += 1;
        }
        self.char_classes.insert(class, yes);
        yes
    }

    fn refresh_chars<P: Proc>(&mut self, ue: &Ue<P>) {
        let all = ue.objects();
        let mut out = Vec::new();
        for o in all {
            let c = ue.m.u64(o + OBJ_CLASS);
            if self.is_char(ue, c) && !ue.obj_name(o).starts_with("Default__") {
                out.push(o);
            }
        }
        self.chars = out;
        self.chars_at = Some(Instant::now());
    }

    /// The stats thread outlives every use of this, so a send can't fail in
    /// a way worth handling.
    fn send(&self, seen: Seen) {
        let _ = self.seen.send(seen);
    }

    /// One poll: hands anything new to [`GameStats`].
    fn poll<P: Proc>(
        &mut self,
        ue: &Ue<P>,
        game: Option<u64>,
        players: &[(u64, i64, String)],
    ) {
        let read = |g: u64| {
            let gb = Buf(ue.m.bytes(g, (self.gameplay_frame?.off.max(self.session_state?.off) + 8) as usize)?);
            Some((gb.i(self.session_state), gb.i(self.gameplay_frame)))
        };
        let (state, gf) = game.filter(|&g| ue.alive(g)).and_then(read).unwrap_or((0, -1));
        if state != 4 {
            // a game just ended: one last pass, then the overlay goes back
            self.last_gf = -1;
            if std::mem::take(&mut self.recording) {
                self.send(Seen::GameOver);
            }
            return;
        }
        if gf == self.last_gf {
            return;
        }
        // Online games roll back: the frame counter steps back a few frames
        // and the game re-simulates them faster than we can sample. Frames
        // seen again replace what was recorded (see `GameStats::take`); ones
        // re-simulated unseen keep the earlier, predicted copy rather than
        // leaving a hole. Only a big jump back is a new game (normally the
        // results screen in between has already closed the last one).
        if (gf < self.last_gf && self.last_gf - gf > ROLLBACK_MAX) || !self.recording {
            self.recording = true;
            self.fighters.clear();
            self.send(Seen::NewGame);
            self.chars_at = None;
        }
        self.last_gf = gf;
        // A full object scan takes a few hundred ms (frames go unsampled
        // meanwhile), so only when a fighter is missing or gone, at most
        // once a second.
        let need = self.chars.is_empty()
            || self.fighters.len() < 2
            || self.chars.iter().any(|&o| !ue.alive(o));
        if self.chars_at.is_none() || (need && self.chars_at.is_none_or(|t| t.elapsed() > Duration::from_secs(1))) {
            self.refresh_chars(ue);
            self.player_comp = players.iter().map(|(o, e, _)| (*o, *e)).collect();
            self.tags = players.iter().map(|(_, e, t)| (e - 1, t.clone())).collect();
            self.send(Seen::Tags(self.tags.clone()));
        }
        let stocks: HashMap<i64, Option<i64>> = players
            .iter()
            .map(|(o, e, _)| (e - 1, self.stocks.map(|l| ue.m.i32(o + l.off) as i64)))
            .collect();
        let mut cs: Vec<Option<CharFrame>> = vec![None; 4];
        let mut by_slot: Vec<(i64, i64, CharFrame, u64)> = Vec::new();
        for &o in &self.chars {
            if !ue.alive(o) {
                continue;
            }
            if let Some((pe, cf)) = self.layout.frame(ue, o, None) {
                if pe >= 1 {
                    by_slot.push((pe - 1, cf.entity, cf, o));
                }
            }
        }
        // the lowest entity index per slot is the fighter (others are clones)
        by_slot.sort_by_key(|(s, e, _, _)| (*s, *e));
        for (slot, _, mut cf, o) in by_slot {
            let Some(cell) = cs.get_mut(slot as usize) else { continue };
            if cell.is_some() {
                continue;
            }
            cf.stocks = stocks.get(&slot).copied().flatten();
            if !self.fighters.contains(&slot) {
                self.fighters.push(slot);
                self.send(Seen::Fighter(Fighter {
                    slot,
                    character: fighter_name(&ue.obj_name(ue.m.u64(o + OBJ_CLASS))),
                    tag: self.tags.get(&slot).cloned(),
                    online_name: None,
                }));
            }
            *cell = Some(cf);
        }
        self.send(Seen::Frame(Frame { ms: gf as f64 * 1000.0 / 60.0, gameplay_frame: gf, chars: cs }));
    }
}

// ------------------------------------------------------------------ the reader thread

pub type LiveLog = Box<dyn Fn(&str) + Send + Sync>;

/// Polls the game in a background thread while it runs; finished games
/// queue up for [`LiveReader::take_near`]. Stops when dropped.
pub struct LiveReader {
    games: Arc<Mutex<VecDeque<LiveGame>>>,
    stats: Arc<Mutex<Option<LiveStats>>>,
    status: Arc<Mutex<String>>,
    stop: Arc<AtomicBool>,
}

impl LiveReader {
    pub const POLL: Duration = Duration::from_millis(300);

    pub fn start(log: LiveLog) -> Self {
        let games = Arc::new(Mutex::new(VecDeque::new()));
        let status = Arc::new(Mutex::new("waiting for Rivals 2".to_string()));
        let stop = Arc::new(AtomicBool::new(false));
        let stats = Arc::new(Mutex::new(None));
        let (g, st, sp, ls) = (games.clone(), status.clone(), stop.clone(), stats.clone());
        std::thread::Builder::new()
            .name("live-reader".into())
            .spawn(move || run(g, st, sp, ls, log))
            .ok();
        Self { games, stats, status, stop }
    }

    /// A reader fed by hand (tests).
    pub fn manual() -> Self {
        Self {
            games: Arc::new(Mutex::new(VecDeque::new())),
            stats: Arc::new(Mutex::new(None)),
            status: Arc::new(Mutex::new("manual".into())),
            stop: Arc::new(AtomicBool::new(true)),
        }
    }

    pub fn push(&self, g: LiveGame) {
        self.games.lock().unwrap().push_back(g);
    }

    /// The current game's stats (in_game), or the last game's once it ended.
    pub fn stats(&self) -> Option<LiveStats> {
        self.stats.lock().unwrap().clone()
    }

    /// Set the stats by hand (tests).
    pub fn set_stats(&self, s: Option<LiveStats>) {
        *self.stats.lock().unwrap() = s;
    }

    pub fn status(&self) -> String {
        self.status.lock().unwrap().clone()
    }

    /// The game seen ending closest to `at` (within `window` seconds) that
    /// `fits`, removed from the queue; older ones are dropped.
    pub fn take_near(&self, at: i64, window: i64, fits: impl Fn(&LiveGame) -> bool) -> Option<LiveGame> {
        let mut q = self.games.lock().unwrap();
        q.retain(|g| g.at >= at - 600);
        let best = q
            .iter()
            .enumerate()
            .filter(|(_, g)| (g.at - at).abs() <= window && fits(g))
            .min_by_key(|(_, g)| (g.at - at).abs())
            .map(|(i, _)| i)?;
        q.remove(best)
    }
}

impl Drop for LiveReader {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Between polls while a game is on: about four samples per 60 Hz frame.
const FRAME_POLL: Duration = Duration::from_millis(4);

fn run(
    games: Arc<Mutex<VecDeque<LiveGame>>>,
    status: Arc<Mutex<String>>,
    stop: Arc<AtomicBool>,
    stats: Arc<Mutex<Option<LiveStats>>>,
    log: LiveLog,
) {
    let set_status = |s: &str| *status.lock().unwrap() = s.to_string();
    let mut last_err = String::new();
    let mut fails = 0u32;
    while !stop.load(Ordering::Relaxed) {
        let mut att = match Attached::attach(&stats) {
            Ok(a) => a,
            Err(e) => {
                // While the game is still starting its tables aren't built
                // yet: only a failure that persists (~30 s) is worth a log line.
                fails = if e.contains("not running") { 0 } else { fails + 1 };
                if fails == 6 {
                    log(&format!("live reader: {e}"));
                }
                if e != last_err {
                    set_status(&e);
                    last_err = e;
                }
                sleep_unless(&stop, Duration::from_secs(5));
                continue;
            }
        };
        last_err.clear();
        fails = 0;
        log("live reader: attached to Rivals 2");
        set_status("reading Rivals 2");
        let mut tracker = Tracker::default();
        let mut next_snap = Instant::now();
        while !stop.load(Ordering::Relaxed) && att.alive() {
            att.sample();
            if Instant::now() < next_snap {
                std::thread::sleep(if att.in_game() { FRAME_POLL } else { next_snap - Instant::now() });
                continue;
            }
            next_snap = Instant::now() + LiveReader::POLL;
            let (players, game) = att.snapshot();
            if let Some(g) = tracker.observe(&players, &game, Instant::now()) {
                let w = g.players.iter().find(|p| p.won);
                log(&format!(
                    "live: game over, {} won ({})",
                    w.map(|p| p.tag.as_str()).unwrap_or("?"),
                    g.players
                        .iter()
                        .map(|p| format!("{}({}) {}", p.tag, p.char_code, p.wins))
                        .collect::<Vec<_>>()
                        .join(" vs ")
                ));
                games.lock().unwrap().push_back(g);
            }
        }
        set_status("waiting for Rivals 2");
    }
}

fn sleep_unless(stop: &AtomicBool, d: Duration) {
    let end = Instant::now() + d;
    while Instant::now() < end && !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(100).min(end - Instant::now()));
    }
}

// ------------------------------------------------------------------ tests

#[cfg(test)]
mod tests {
    use super::*;

    fn p(e: i64, tag: &str, wins: i64, hist: &[bool]) -> PlayerSnap {
        PlayerSnap {
            entity_index: Some(e),
            tag: tag.into(),
            display_name: format!("{tag}acct"),
            steam_id: format!("7656{e}"),
            palette: "CS_Fle_Champion_Gold".into(),
            is_cpu: false,
            wins,
            history: hist.to_vec(),
        }
    }

    #[test]
    fn a_ko_emits_one_game_with_the_winner_and_set_state() {
        let mut t = Tracker::default();
        let g = GameSnap { tourney: Some(true), wins_required: Some(2) };
        let t0 = Instant::now();
        // attach mid-set: baseline only
        assert!(t.observe(&[p(1, "A", 1, &[true]), p(2, "B", 0, &[false])], &g, t0).is_none());
        assert!(t.observe(&[p(1, "A", 1, &[true]), p(2, "B", 0, &[false])], &g, t0).is_none());
        // KO: both appended
        let got = t
            .observe(&[p(1, "A", 1, &[true, false]), p(2, "B", 1, &[false, true])], &g, t0)
            .expect("game");
        assert_eq!(got.players.len(), 2);
        let w = got.players.iter().find(|x| x.won).unwrap();
        assert_eq!((w.tag.as_str(), w.wins, w.games), ("B", 1, 2));
        assert_eq!(got.players[0].char_code, "Fle");
        assert_eq!(got.wins_required, Some(2));
        // nothing more until the next KO
        assert!(t.observe(&[p(1, "A", 1, &[true, false]), p(2, "B", 1, &[false, true])], &g, t0).is_none());
    }

    #[test]
    fn waits_for_the_other_side_then_gives_up_after_the_grace() {
        let mut t = Tracker::default();
        let g = GameSnap::default();
        let t0 = Instant::now();
        t.observe(&[p(1, "A", 0, &[]), p(2, "B", 0, &[])], &g, t0);
        // only A's entry landed so far
        assert!(t.observe(&[p(1, "A", 1, &[true]), p(2, "B", 0, &[])], &g, t0).is_none());
        // B's lands next poll
        let got = t.observe(&[p(1, "A", 1, &[true]), p(2, "B", 0, &[false])], &g, t0 + Duration::from_millis(300));
        assert!(got.is_some());
    }

    #[test]
    fn new_entities_after_a_map_load_are_a_baseline_not_a_game() {
        let mut t = Tracker::default();
        let g = GameSnap::default();
        let t0 = Instant::now();
        t.observe(&[p(1, "A", 0, &[]), p(2, "B", 0, &[])], &g, t0);
        // entities recreated with a different index, carrying the set's history
        assert!(t.observe(&[p(3, "A", 1, &[true]), p(4, "B", 0, &[false])], &g, t0).is_none());
    }

    #[test]
    fn duplicates_while_loading_count_once() {
        let mut t = Tracker::default();
        let g = GameSnap::default();
        let t0 = Instant::now();
        t.observe(&[p(1, "A", 0, &[]), p(2, "B", 0, &[])], &g, t0);
        let got = t
            .observe(
                &[p(1, "A", 1, &[true]), p(1, "A", 1, &[true]), p(2, "B", 0, &[false])],
                &g,
                t0,
            )
            .unwrap();
        assert_eq!(got.players.len(), 2);
    }

    /// The stats thread, fed the way the sampler feeds it (a rollback
    /// included), ends up with what analysing the whole game gives; and a
    /// game that vanishes mid-match doesn't stay "in game".
    #[test]
    fn the_stats_thread_matches_a_direct_analysis() {
        use crate::replay_review::tests::{cf, timeline};
        let t = timeline(300, |i| {
            let mut d = cf(50.0, 0.0, if i < 100 { 0 } else { 12 }, 0, "Idle");
            if (100..120).contains(&i) {
                (d.last_hit_by, d.hitstun, d.kbx, d.last_hit_damage) = (0, 120 - i as i64, 9.0, 12);
            }
            (cf(0.0, 0.0, 0, 0, "FAir"), d)
        });
        let tags = HashMap::from([(0, "A".to_string()), (1, "B".to_string())]);
        let want = LiveStats::from_timeline(&t, &tags, false);
        assert_eq!((want.players.len(), want.players[1].percent, want.players[0].hits), (2, 12, 1));

        for quit_mid_game in [false, true] {
            let out = Arc::new(Mutex::new(None));
            let tx = GameStats::spawn(out.clone());
            tx.send(Seen::NewGame).unwrap();
            tx.send(Seen::Tags(tags.clone())).unwrap();
            for f in &t.fighters {
                tx.send(Seen::Fighter(f.clone())).unwrap();
            }
            for (i, f) in t.frames.iter().enumerate() {
                if i == 200 {
                    // mispredicted, then re-simulated below
                    for g in 195..200 {
                        let mut wrong = t.frames[g].clone();
                        wrong.chars[1].as_mut().unwrap().damage = 99;
                        tx.send(Seen::Frame(wrong)).unwrap();
                    }
                    for g in 195..200 {
                        tx.send(Seen::Frame(t.frames[g].clone())).unwrap();
                    }
                }
                tx.send(Seen::Frame(f.clone())).unwrap();
            }
            if !quit_mid_game {
                tx.send(Seen::GameOver).unwrap();
            }
            drop(tx);
            let until = Instant::now() + Duration::from_secs(10);
            while out.lock().unwrap().as_ref() != Some(&want) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(out.lock().unwrap().as_ref(), Some(&want));
        }
    }

    #[test]
    fn take_near_picks_the_closest_fitting_game() {
        let r = LiveReader::manual();
        let mk = |at: i64, tag: &str| LiveGame {
            at,
            players: vec![LivePlayer {
                tag: tag.into(),
                display_name: String::new(),
                steam_id: String::new(),
                char_code: "Fle".into(),
                entity_index: None,
                is_cpu: false,
                won: true,
                wins: 1,
                games: 1,
            }],
            tourney: None,
            wins_required: None,
        };
        r.push(mk(1000, "A"));
        r.push(mk(1100, "B"));
        assert!(r.take_near(1050, 20, |_| true).is_none());
        assert_eq!(r.take_near(1103, 20, |g| g.players[0].tag == "B").unwrap().at, 1100);
        assert!(r.take_near(1103, 20, |_| true).is_none(), "taken once");
        assert_eq!(palette_char("CS_Bur_Collie_Red"), "Bur");
    }
}
