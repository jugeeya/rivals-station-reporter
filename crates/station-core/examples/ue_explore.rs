//! Research tool: explore a running Rivals 2's Unreal reflection data,
//! read-only (`/proc/<pid>/mem`). Linux only.
//!
//! cargo run --release -p station-core --example ue_explore -- <cmd> ...
//!   classes <substr>          classes/structs whose name contains substr
//!   props <Name>              a class's or struct's properties (with supers)
//!   find <substr>             property names containing substr, by owner class
//!   dump <Class>              every live instance, all readable fields
//!   watch <Class> <f1,f2..>   poll those fields every frame, print changes
#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("Linux only (reads /proc/<pid>/mem).");
}

#[cfg(target_os = "linux")]
fn main() {
    linux::main()
}

#[cfg(target_os = "linux")]
mod linux {
    use serde_json::{json, Value};
    use std::collections::HashMap;
    use std::fs::File;
    use std::os::unix::fs::FileExt;
    use std::time::{Duration, Instant};

    // UE5 layout as shipped in Rivals 2 (engine-level, not game-level).
    const OBJ_INDEX: u64 = 0x0C;
    const OBJ_CLASS: u64 = 0x10;
    const OBJ_NAME: u64 = 0x18;
    const OBJ_OUTER: u64 = 0x20;
    const STRUCT_SUPER: u64 = 0x40;
    const STRUCT_CHILD_PROPS: u64 = 0x50;
    const FIELD_CLASS: u64 = 0x08; // FFieldClass*, whose FName is at +8
    const FIELDCLASS_NAME: u64 = 0x08;
    const FIELD_OWNER: u64 = 0x10; // FFieldVariant, low bit tags a UObject owner
    const FIELD_NEXT: u64 = 0x18;
    const FIELD_NAME: u64 = 0x20;
    const PROP_ARRAY_DIM: u64 = 0x30;
    const PROP_ELEMENT_SIZE: u64 = 0x34;
    const PROP_OFFSET: u64 = 0x44;
    const PROP_STRUCT_OR_INNER: u64 = 0x70; // FStructProperty::Struct; FArrayProperty::Inner is at or just past it
    const ITEM_SIZE: u64 = 0x18; // FUObjectItem, object pointer at +8
    const ITEM_OBJECT: u64 = 0x08;

    struct Mem {
        f: File,
        maps: Vec<(u64, u64, String, String)>,
        image: (u64, u64),
    }

    impl Mem {
        fn open(pid: u32) -> std::io::Result<Mem> {
            let f = File::open(format!("/proc/{pid}/mem"))?;
            let mut maps = vec![];
            for l in std::fs::read_to_string(format!("/proc/{pid}/maps"))?.lines() {
                let mut it = l.splitn(6, ' ');
                let range = it.next().unwrap_or("");
                let perm = it.next().unwrap_or("").to_string();
                let name = it.nth(3).unwrap_or("").trim().to_string();
                let (a, b) = range.split_once('-').unwrap_or(("0", "0"));
                let (a, b) = (u64::from_str_radix(a, 16).unwrap_or(0), u64::from_str_radix(b, 16).unwrap_or(0));
                maps.push((a, b, perm, name));
            }
            let exe: Vec<_> = maps.iter().filter(|m| m.3.ends_with("Rivals2-Win64-Shipping.exe")).collect();
            let mut image = (exe.first().map_or(0, |m| m.0), exe.iter().map(|m| m.1).max().unwrap_or(0));
            // Wine may map only the PE headers from the file (sections are
            // anonymous); SizeOfImage gives the real extent.
            let mut h = [0u8; 0x400];
            if image.0 != 0 && f.read_exact_at(&mut h, image.0).is_ok() && &h[..2] == b"MZ" {
                let pe = u32::from_le_bytes(h[0x3c..0x40].try_into().unwrap()) as usize;
                if pe + 0x54 <= h.len() && &h[pe..pe + 4] == b"PE\0\0" {
                    let size = u32::from_le_bytes(h[pe + 0x50..pe + 0x54].try_into().unwrap()) as u64;
                    image.1 = image.1.max(image.0 + size);
                }
            }
            Ok(Mem { f, maps, image })
        }
        fn bytes(&self, a: u64, n: usize) -> Option<Vec<u8>> {
            let mut b = vec![0; n];
            self.f.read_exact_at(&mut b, a).ok()?;
            Some(b)
        }
        fn u64(&self, a: u64) -> u64 {
            self.bytes(a, 8).map_or(0, |b| u64::from_le_bytes(b.try_into().unwrap()))
        }
        fn i32(&self, a: u64) -> i32 {
            self.bytes(a, 4).map_or(0, |b| i32::from_le_bytes(b.try_into().unwrap()))
        }
        fn u32(&self, a: u64) -> u32 {
            self.i32(a) as u32
        }
        fn u8(&self, a: u64) -> u8 {
            self.bytes(a, 1).map_or(0, |b| b[0])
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
        /// Writable private regions, optionally only those inside the exe image.
        fn rw_regions(&self, image_only: bool) -> impl Iterator<Item = (u64, Vec<u8>)> + '_ {
            self.maps.iter().filter_map(move |(a, b, perm, _)| {
                let in_image = *a >= self.image.0 && *a < self.image.1;
                if !perm.starts_with("rw") || b - a > 1 << 31 || image_only != in_image && image_only {
                    return None;
                }
                Some((*a, self.bytes(*a, (b - a) as usize)?))
            })
        }
    }

    fn find_u64(hay: &[u8], v: u64) -> impl Iterator<Item = usize> + '_ {
        let needle = v.to_le_bytes();
        hay.chunks_exact(8).enumerate().filter(move |(_, c)| *c == needle).map(|(i, _)| i * 8)
    }

    fn find_name_pool(m: &Mem) -> Option<u64> {
        let pat = b"None";
        let mut block0 = None;
        'outer: for (base, b) in m.rw_regions(false) {
            let mut i = 0;
            while let Some(p) = b[i..].windows(4).position(|w| w == pat) {
                let at = i + p;
                if at >= 2 && at + 20 <= b.len() && &b[at + 6..at + 18] == b"ByteProperty" {
                    let h = u16::from_le_bytes([b[at - 2], b[at - 1]]);
                    if h >> 6 == 4 {
                        block0 = Some(base + at as u64 - 2);
                        break 'outer;
                    }
                }
                i = at + 1;
            }
        }
        let block0 = block0?;
        for (base, b) in m.rw_regions(true) {
            if let Some(off) = find_u64(&b, block0).next() {
                return Some(base + off as u64 - 0x10); // FNamePool { lock, cursor, Blocks[] }
            }
        }
        None
    }

    fn find_object_array(m: &Mem) -> Option<u64> {
        for (base, b) in m.rw_regions(true) {
            for off in (0..b.len().saturating_sub(0x18)).step_by(8) {
                let r = |k: usize| i32::from_le_bytes(b[off + k..off + k + 4].try_into().unwrap());
                let (num, max, nc, mc) = (r(8), r(12), r(16), r(20));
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
        None
    }

    struct Ue {
        m: Mem,
        pool: u64,
        objects: u64,
        names: std::cell::RefCell<HashMap<u32, String>>,
    }

    impl Ue {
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
        /// The object is still registered at its own index (not freed by a map change).
        fn alive(&self, o: u64) -> bool {
            let idx = self.m.i32(o + OBJ_INDEX);
            if idx < 0 || idx >= self.m.i32(self.objects + 8) {
                return false;
            }
            let chunk = self.m.u64(self.m.u64(self.objects) + (idx as u64 >> 16) * 8);
            self.m.u64(chunk + (idx as u64 & 0xFFFF) * ITEM_SIZE + ITEM_OBJECT) == o
        }
        /// (name, field class, offset, property ptr) for a struct and its supers.
        fn props(&self, mut st: u64) -> Vec<(String, String, u64, u64)> {
            let mut out = vec![];
            while st != 0 {
                let mut p = self.m.u64(st + STRUCT_CHILD_PROPS);
                while p != 0 {
                    let cls = self.name(self.m.u32(self.m.u64(p + FIELD_CLASS) + FIELDCLASS_NAME));
                    out.push((self.name(self.m.u32(p + FIELD_NAME)), cls, self.m.i32(p + PROP_OFFSET) as u64, p));
                    p = self.m.u64(p + FIELD_NEXT);
                }
                st = self.m.u64(st + STRUCT_SUPER);
            }
            out
        }
        /// Reads a property's value as JSON, unwrapping SnapNet `Value` wrappers.
        fn read(&self, a: u64, prop: u64, cls: &str, depth: u32) -> Value {
            match cls {
                "StrProperty" => json!(self.m.fstring(a)),
                "FloatProperty" => json!(f32::from_le_bytes(self.m.bytes(a, 4).unwrap_or(vec![0; 4]).try_into().unwrap())),
                "DoubleProperty" => json!(f64::from_bits(self.m.u64(a))),
                "Int64Property" | "UInt64Property" => json!(self.m.u64(a) as i64),
                "UInt32Property" => json!(self.m.u32(a)),
                "Int16Property" | "UInt16Property" => json!(self.m.bytes(a, 2).map_or(0, |b| i16::from_le_bytes([b[0], b[1]]))),
                "Int8Property" => json!(self.m.u8(a) as i8),
                "ObjectProperty" | "WeakObjectProperty" => {
                    let o = self.m.u64(a);
                    if o == 0 { json!(null) } else { json!(format!("{}@{o:#x}", self.obj_name(o))) }
                }
                "IntProperty" => json!(self.m.i32(a)),
                "BoolProperty" | "ByteProperty" | "EnumProperty" => json!(self.m.u8(a)),
                "NameProperty" => json!(self.name(self.m.u32(a))),
                "ArrayProperty" => {
                    // FArrayProperty::Inner: the field just past the base FProperty whose owner is this property.
                    let Some(inner) = (0..4)
                        .map(|k| self.m.u64(prop + PROP_STRUCT_OR_INNER + k * 8))
                        .find(|&c| c != 0 && self.m.u64(c + FIELD_OWNER) & !1 == prop)
                    else {
                        return Value::Null;
                    };
                    let icls = self.name(self.m.u32(self.m.u64(inner + FIELD_CLASS) + FIELDCLASS_NAME));
                    let (data, n) = (self.m.u64(a), self.m.i32(a + 8));
                    let size = self.m.i32(inner + PROP_ELEMENT_SIZE) as u64;
                    if !(0..=64).contains(&n) || depth > 3 {
                        return Value::Null;
                    }
                    Value::Array((0..n as u64).map(|i| self.read(data + i * size, inner, &icls, depth + 1)).collect())
                }
                "StructProperty" if depth <= 3 => {
                    let st = self.m.u64(prop + PROP_STRUCT_OR_INNER);
                    let fields = self.props(st);
                    if self.obj_name(st).starts_with("SnapNetProperty") {
                        if let Some((_, c, off, p)) = fields.iter().find(|f| f.0 == "Value") {
                            return self.read(a + off, *p, c, depth + 1);
                        }
                    }
                    let mut obj = serde_json::Map::new();
                    for (n, c, off, p) in &fields {
                        if !matches!(n.as_str(), "Relevance" | "UseAsEventId" | "DiscontinuityFlag" | "Interpolate" | "DiscontinuitiesSupported" | "Clamped") {
                            obj.insert(n.clone(), self.read(a + off, *p, c, depth + 1));
                        }
                    }
                    Value::Object(obj)
                }
                _ => Value::Null,
            }
        }
        fn fields(&self, o: u64, want: &[&str]) -> Value {
            let props = self.props(self.m.u64(o + OBJ_CLASS));
            let mut obj = serde_json::Map::new();
            for w in want {
                if let Some((n, c, off, p)) = props.iter().find(|f| f.0 == *w) {
                    obj.insert(n.clone(), self.read(o + off, *p, c, 0));
                }
            }
            Value::Object(obj)
        }
    }

    #[derive(Default)]
    struct UsmapWriter {
        names: Vec<String>,
        ids: HashMap<String, u32>,
    }

    impl UsmapWriter {
        fn name(&mut self, n: &str) -> u32 {
            if let Some(&i) = self.ids.get(n) {
                return i;
            }
            let i = self.names.len() as u32;
            self.names.push(n.to_string());
            self.ids.insert(n.to_string(), i);
            i
        }
    }

    /// The FField children a container property points at (FArrayProperty::Inner,
    /// FMapProperty::KeyProp/ValueProp, FEnumProperty::UnderlyingProp...), in
    /// layout order: pointers just past the base FProperty whose owner is `prop`.
    fn child_fields(ue: &Ue, prop: u64) -> Vec<u64> {
        (0..4)
            .map(|k| ue.m.u64(prop + PROP_STRUCT_OR_INNER + k * 8))
            .filter(|&c| c != 0 && ue.m.u64(c + FIELD_OWNER) & !1 == prop)
            .collect()
    }

    fn write_ptype(ue: &Ue, w: &mut UsmapWriter, body: &mut Vec<u8>, p: u64, depth: u32) {
        let cls = ue.name(ue.m.u32(ue.m.u64(p + FIELD_CLASS) + FIELDCLASS_NAME));
        let id: u8 = match cls.as_str() {
            "ByteProperty" => 0,
            "BoolProperty" => 1,
            "IntProperty" => 2,
            "FloatProperty" => 3,
            "ObjectProperty" | "ClassProperty" | "ObjectPtrProperty" | "ClassPtrProperty" => 4,
            "NameProperty" => 5,
            "DelegateProperty" => 6,
            "DoubleProperty" => 7,
            "ArrayProperty" => 8,
            "StructProperty" => 9,
            "StrProperty" => 10,
            "TextProperty" => 11,
            "InterfaceProperty" => 12,
            "MulticastDelegateProperty" | "MulticastInlineDelegateProperty" | "MulticastSparseDelegateProperty" => 13,
            "WeakObjectProperty" => 14,
            "LazyObjectProperty" => 15,
            "SoftObjectProperty" | "SoftClassProperty" => 17,
            "UInt64Property" => 18,
            "UInt32Property" => 19,
            "UInt16Property" => 20,
            "Int64Property" => 21,
            "Int16Property" => 22,
            "Int8Property" => 23,
            "MapProperty" => 24,
            "SetProperty" => 25,
            "EnumProperty" => 26,
            "FieldPathProperty" => 27,
            "OptionalProperty" => 28,
            "Utf8StrProperty" => 29,
            "AnsiStrProperty" => 30,
            _ => {
                eprintln!("unknown property class {cls}");
                0
            }
        };
        body.push(id);
        let kids = if depth < 4 { child_fields(ue, p) } else { vec![] };
        match id {
            9 => {
                let st = ue.m.u64(p + PROP_STRUCT_OR_INNER);
                body.extend(w.name(&ue.obj_name(st)).to_le_bytes());
            }
            26 => {
                // FEnumProperty { FNumericProperty* UnderlyingProp; UEnum* Enum; }
                match kids.first() {
                    Some(&u) => write_ptype(ue, w, body, u, depth + 1),
                    None => body.push(0),
                }
                let e = ue.m.u64(p + PROP_STRUCT_OR_INNER + 8);
                body.extend(w.name(&if e == 0 { String::new() } else { ue.obj_name(e) }).to_le_bytes());
            }
            8 | 25 | 28 => match kids.first() {
                Some(&k) => write_ptype(ue, w, body, k, depth + 1),
                None => body.push(0),
            },
            24 => {
                for i in 0..2 {
                    match kids.get(i) {
                        Some(&k) => write_ptype(ue, w, body, k, depth + 1),
                        None => body.push(0),
                    }
                }
            }
            _ => {}
        }
    }

    fn game_pid() -> Option<u32> {
        std::fs::read_dir("/proc").ok()?.flatten().find_map(|e| {
            let pid: u32 = e.file_name().to_str()?.parse().ok()?;
            let cmd = std::fs::read(e.path().join("cmdline")).ok()?;
            let exe = cmd.split(|&c| c == 0).next()?;
            exe.ends_with(b"Rivals2-Win64-Shipping.exe").then_some(pid)
        })
    }

    fn class_name(ue: &Ue, o: u64) -> String {
        ue.obj_name(ue.m.u64(o + OBJ_CLASS))
    }

    pub fn main() {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let pid = game_pid().expect("Rivals 2 is not running");
        let m = Mem::open(pid).expect("open /proc/<pid>/mem");
        let pool = find_name_pool(&m).expect("FNamePool not found");
        let objects = find_object_array(&m).expect("GUObjectArray not found");
        let ue = Ue { m, pool, objects, names: Default::default() };
        let all = ue.objects();
        let is_type = |o: u64| matches!(class_name(&ue, o).as_str(), "Class" | "ScriptStruct" | "BlueprintGeneratedClass");
        let by_name = |n: &str| all.iter().copied().find(|&o| is_type(o) && ue.obj_name(o) == n);
        let arg = |i: usize| args.get(i).map(String::as_str).unwrap_or("");
        match arg(0) {
            "classes" => {
                let q = arg(1).to_lowercase();
                for &o in &all {
                    if is_type(o) && ue.obj_name(o).to_lowercase().contains(&q) {
                        let mut chain = vec![];
                        let mut s = ue.m.u64(o + STRUCT_SUPER);
                        while s != 0 && chain.len() < 8 {
                            chain.push(ue.obj_name(s));
                            s = ue.m.u64(s + STRUCT_SUPER);
                        }
                        let live = all.iter().filter(|&&x| ue.m.u64(x + OBJ_CLASS) == o).count();
                        println!("{} [{}] live={live} : {}", ue.obj_name(o), class_name(&ue, o), chain.join(" < "));
                    }
                }
            }
            "props" => {
                let st = by_name(arg(1)).expect("no such class/struct");
                for (n, c, off, p) in ue.props(st) {
                    let owner = ue.m.u64(p + FIELD_OWNER) & !1;
                    let sub = if c == "StructProperty" || c == "ObjectProperty" {
                        format!(" {}", ue.obj_name(ue.m.u64(p + PROP_STRUCT_OR_INNER)))
                    } else { String::new() };
                    println!("{off:#06x} {n}: {c}{sub}   ({})", ue.obj_name(owner));
                }
            }
            "find" => {
                let q = arg(1).to_lowercase();
                for &o in &all {
                    if !is_type(o) { continue }
                    let mut p = ue.m.u64(o + STRUCT_CHILD_PROPS);
                    while p != 0 {
                        let n = ue.name(ue.m.u32(p + FIELD_NAME));
                        if n.to_lowercase().contains(&q) {
                            let c = ue.name(ue.m.u32(ue.m.u64(p + FIELD_CLASS) + FIELDCLASS_NAME));
                            println!("{}.{n}: {c} @{:#x}", ue.obj_name(o), ue.m.i32(p + PROP_OFFSET));
                        }
                        p = ue.m.u64(p + FIELD_NEXT);
                    }
                }
            }
            "dump" => {
                let c = by_name(arg(1)).expect("no such class");
                for &o in all.iter().filter(|&&x| ue.m.u64(x + OBJ_CLASS) == c) {
                    let names: Vec<String> = ue.props(c).into_iter().map(|f| f.0).collect();
                    let want: Vec<&str> = names.iter().map(String::as_str).collect();
                    println!("{} @{o:#x} outer={}", ue.obj_name(o), ue.obj_name(ue.m.u64(o + OBJ_OUTER)));
                    println!("{}", serde_json::to_string_pretty(&ue.fields(o, &want)).unwrap());
                }
            }
            "watch" => {
                let c = by_name(arg(1)).expect("no such class");
                let want: Vec<&str> = arg(2).split(',').collect();
                let insts: Vec<u64> = all.iter().copied()
                    .filter(|&x| ue.m.u64(x + OBJ_CLASS) == c && !ue.obj_name(x).starts_with("Default__")).collect();
                let t0 = Instant::now();
                let mut last = String::new();
                loop {
                    let v: Vec<Value> = insts.iter().filter(|&&o| ue.alive(o)).map(|&o| ue.fields(o, &want)).collect();
                    if v.is_empty() { eprintln!("instances gone"); break }
                    let line = serde_json::to_string(&v).unwrap();
                    if line != last {
                        println!("{:8.3} {line}", t0.elapsed().as_secs_f64());
                        last = line;
                    }
                    std::thread::sleep(Duration::from_millis(8));
                }
            }
            "enum" => {
                // UEnum (UE 5.8): after UField (0x30) and the CppType FString
                // (0x30..0x40) come two parallel arrays, FNames at 0x40 and
                // int64 values at 0x48 (pointers tagged in the low bit), and
                // the entry count at 0x50
                let e = all
                    .iter()
                    .copied()
                    .find(|&o| class_name(&ue, o) == "Enum" && ue.obj_name(o) == arg(1))
                    .expect("no such enum");
                let names = ue.m.u64(e + 0x40) & !1;
                let values = ue.m.u64(e + 0x48) & !1;
                let num = ue.m.i32(e + 0x50).clamp(0, 4096) as u64;
                let entries: Vec<Value> = (0..num)
                    .map(|i| {
                        let n = ue.name(ue.m.u32(names + i * 8));
                        let v = ue.m.u64(values + i * 8) as i64;
                        serde_json::json!([v, n.rsplit("::").next().unwrap_or(&n)])
                    })
                    .collect();
                println!("{}", serde_json::to_string(&entries).unwrap());
            }
            "usmap" => {
                // Every registered class/struct and enum, written as a .usmap
                // (v4: explicit enum values, uncompressed) so cooked assets
                // with unversioned properties can be read against this build.
                let out = if arg(1).is_empty() { "Rivals2.usmap" } else { arg(1) };
                let mut w = UsmapWriter::default();
                let mut enums = vec![];
                let mut structs = vec![];
                for &o in &all {
                    let c = class_name(&ue, o);
                    if c == "Enum" || c == "UserDefinedEnum" {
                        let names = ue.m.u64(o + 0x40) & !1;
                        let values = ue.m.u64(o + 0x48) & !1;
                        let num = ue.m.i32(o + 0x50).clamp(0, 65535) as u64;
                        let entries: Vec<(i64, String)> = (0..num)
                            .map(|i| (ue.m.u64(values + i * 8) as i64, ue.name(ue.m.u32(names + i * 8))))
                            .collect();
                        enums.push((ue.obj_name(o), entries));
                    } else if matches!(c.as_str(), "Class" | "ScriptStruct" | "BlueprintGeneratedClass" | "UserDefinedStruct" | "WidgetBlueprintGeneratedClass" | "AnimBlueprintGeneratedClass") {
                        structs.push(o);
                    }
                }
                let mut body = Vec::new();
                let wr_enums = |w: &mut UsmapWriter, body: &mut Vec<u8>| {
                    body.extend((enums.len() as u32).to_le_bytes());
                    for (n, entries) in &enums {
                        let id = w.name(n);
                        body.extend(id.to_le_bytes());
                        body.extend((entries.len().min(65535) as u16).to_le_bytes());
                        for (v, en) in entries.iter().take(65535) {
                            body.extend(v.to_le_bytes());
                            body.extend(w.name(en).to_le_bytes());
                        }
                    }
                };
                wr_enums(&mut w, &mut body);
                body.extend((structs.len() as u32).to_le_bytes());
                let mut nprops = 0usize;
                for &st in &structs {
                    body.extend(w.name(&ue.obj_name(st)).to_le_bytes());
                    let sup = ue.m.u64(st + STRUCT_SUPER);
                    body.extend((if sup == 0 { u32::MAX } else { w.name(&ue.obj_name(sup)) }).to_le_bytes());
                    let mut own = vec![];
                    let mut p = ue.m.u64(st + STRUCT_CHILD_PROPS);
                    while p != 0 && own.len() < 4096 {
                        own.push(p);
                        p = ue.m.u64(p + FIELD_NEXT);
                    }
                    let dims: Vec<u8> = own.iter().map(|&p| ue.m.i32(p + PROP_ARRAY_DIM).clamp(1, 255) as u8).collect();
                    let total: usize = dims.iter().map(|&d| d as usize).sum();
                    body.extend((total as u16).to_le_bytes());
                    body.extend((own.len() as u16).to_le_bytes());
                    let mut idx = 0u16;
                    for (&p, &d) in own.iter().zip(&dims) {
                        body.extend(idx.to_le_bytes());
                        body.push(d);
                        body.extend(w.name(&ue.name(ue.m.u32(p + FIELD_NAME))).to_le_bytes());
                        write_ptype(&ue, &mut w, &mut body, p, 0);
                        idx += d as u16;
                    }
                    nprops += own.len();
                }
                let mut payload = Vec::new();
                payload.extend((w.names.len() as u32).to_le_bytes());
                for n in &w.names {
                    payload.extend((n.len() as u16).to_le_bytes());
                    payload.extend(n.as_bytes());
                }
                payload.extend(body);
                let mut file = vec![0xC4, 0x30, 4];
                file.extend(0i32.to_le_bytes()); // no versioning info
                file.push(0); // uncompressed
                file.extend((payload.len() as u32).to_le_bytes());
                file.extend((payload.len() as u32).to_le_bytes());
                file.extend(payload);
                std::fs::write(out, file).expect("write usmap");
                eprintln!("wrote {out}: {} enums, {} structs, {nprops} properties, {} names", enums.len(), structs.len(), w.names.len());
            }
            _ => eprintln!("usage: classes|props|find|dump|watch|enum|usmap ..."),
        }
    }
}
