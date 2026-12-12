//! Print what the reporter reads out of replays, one JSON line per file:
//! `cargo run --release -p station-core --example decode_replay -- <file.rpl>...`
use station_core::replay_decode::BuildStore;

fn main() {
    let store = BuildStore::new(None, true);
    for arg in std::env::args().skip(1) {
        let path = std::path::Path::new(&arg);
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or(&arg);
        match store.decode_file(path) {
            Ok(d) => println!("{name}\t{}", serde_json::to_string(&d).unwrap()),
            Err(e) => println!("{name}\tERR {e}"),
        }
    }
}
