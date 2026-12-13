//! Exploration aid: dump entities of the named types as JSON for a range of
//! records: `cargo run --release -p station-core --example dump_entities -- <file.rpl> <from> <to> <type>...`
use station_core::replay_decode::{timeline::dump_entities, BuildStore};

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let store = BuildStore::new(None, true);
    let types: Vec<&str> = a[3..].iter().map(String::as_str).collect();
    let from: usize = a[1].parse().unwrap();
    let to: usize = a[2].parse().unwrap();
    for v in dump_entities(&store, std::path::Path::new(&a[0]), &types, from..to).unwrap() {
        println!("{}", serde_json::to_string(&v).unwrap());
    }
}
