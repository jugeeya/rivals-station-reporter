//! Run the app's live reader on its own and print each game it sees end:
//! `cargo run --release -p station-core --example live_watch`
use station_core::live_reader::LiveReader;

fn main() {
    let r = LiveReader::start(Box::new(|m| eprintln!("{} {m}", chrono::Local::now().format("%H:%M:%S%.3f"))));
    let mut last = String::new();
    loop {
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
