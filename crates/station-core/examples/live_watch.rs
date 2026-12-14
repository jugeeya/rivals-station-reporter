//! Run the app's live reader on its own and print each game it sees end,
//! and the in-game stats as they change:
//! `cargo run --release -p station-core --example live_watch`
use station_core::live_reader::LiveReader;

fn main() {
    let r = LiveReader::start(Box::new(|m| eprintln!("{} {m}", chrono::Local::now().format("%H:%M:%S%.3f"))));
    let mut last = String::new();
    let mut last_stats = None;
    loop {
        let st = r.stats();
        if st != last_stats {
            println!("{} {}", chrono::Local::now().format("%H:%M:%S%.3f"), serde_json::to_string(&st).unwrap());
            last_stats = st;
        }
        let s = r.status();
        if s != last {
            eprintln!("status: {s}");
            last = s;
        }
        if let Some(g) = r.take_near(station_core::now_sec(), 3600, |_| true) {
            println!("{g:?}");
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}
