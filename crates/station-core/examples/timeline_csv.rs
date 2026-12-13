//! Dump a replay's whole-game timeline as CSV (one row per fighter per frame):
//! `cargo run --release -p station-core --example timeline_csv -- <file.rpl>`
use station_core::replay_decode::BuildStore;

fn main() {
    let path = std::env::args().nth(1).expect("replay path");
    let t = BuildStore::new(None, true).timeline_file(std::path::Path::new(&path)).unwrap();
    eprintln!("stage={} fighters={:?} frames={} broken={}", t.stage, t.fighters, t.frames.len(), t.broken_chunks);
    println!("ms,gf,slot,x,y,vx,vy,kbx,kby,dmg,stocks,state,st,anim,win,wt,grounded,facing,hitstun,hitpause,di,lhby,lhdmg,lhatk,shield,intang,invuln,inputs,sx,sy");
    for f in &t.frames {
        for (s, c) in f.chars.iter().enumerate() {
            let Some(c) = c else { continue };
            let anim = c.anim.rsplit('.').next().unwrap_or("");
            println!(
                "{:.0},{},{},{:.1},{:.1},{:.2},{:.2},{:.2},{:.2},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{:.1},{},{},{},{:.2},{:.2}",
                f.ms, f.gameplay_frame, s, c.x, c.y, c.vx, c.vy, c.kbx, c.kby, c.damage, c.stocks.unwrap_or(-1), c.state,
                c.state_timer, anim, c.window, c.window_timer, c.grounded as u8, c.facing, c.hitstun, c.hitpause,
                c.di_angle, c.last_hit_by, c.last_hit_damage, c.last_hit_attack, c.shield_hp, c.intangible,
                c.invulnerable, c.inputs_down, c.stick.0, c.stick.1
            );
        }
    }
}
