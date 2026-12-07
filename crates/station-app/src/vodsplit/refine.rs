//! Video-checked cut points for station-journaled sets.
//!
//! Journals only know when each GAME ENDED, so the set's real edges come from
//! two anchors plus a look at the footage:
//!
//!   * END   = the last game's end + a short victory-screen pad. Exact.
//!   * START = the character-select screen leading into game 1. Found by
//!     scanning 1 frame/second backwards from game 1's end for the gold
//!     "READY TO FIGHT" roster over the purple player cards, then taking the
//!     start of that contiguous run (small gaps merged) — capped so a station
//!     that sat on character select for ages doesn't drag the clip with it.
//!
//! Everything here is pure (frames in, seconds out) so it's unit-tested
//! without a VOD; `ffmpeg::scan_frames` supplies the frames.

use super::ffmpeg::{FRAME_H, FRAME_W};

/// Character select: a bright gold roster band across the top of the screen
/// AND the dark-purple strip/player cards in the lower-middle. Stages with a
/// yellow sky have gold but never that purple, and purple-skied stages have it
/// in the wrong place, which is why all three tests are required.
pub fn is_char_select(frame: &[u8]) -> bool {
    if frame.len() < FRAME_W * FRAME_H * 3 {
        return false;
    }
    let px = |x: usize, y: usize| {
        let i = (y * FRAME_W + x) * 3;
        (frame[i], frame[i + 1], frame[i + 2])
    };
    let frac = |y0: usize, y1: usize, f: &dyn Fn(f32, f32, f32) -> bool| {
        let mut n = 0usize;
        let mut total = 0usize;
        for y in y0..y1 {
            for x in 0..FRAME_W {
                let (r, g, b) = px(x, y);
                let (h, s, v) = rgb_to_hsv(r, g, b);
                total += 1;
                if f(h, s, v) {
                    n += 1;
                }
            }
        }
        n as f32 / total.max(1) as f32
    };
    let is_purple = |h: f32, s: f32, v: f32| h > 0.70 && h < 0.86 && s > 0.30 && v > 0.12 && v < 0.65;
    let gold = frac(8, 20, &|h, s, v| h > 0.10 && h < 0.17 && s > 0.55 && v > 0.65);
    // The "SELECT YOUR CHARACTER" strip + player cards: purple concentrated in
    // the lower-middle rows, and NOT in the upper part of the picture (a
    // purple-skied stage fails that second test).
    let purple_cards = frac(19, 28, &is_purple);
    let purple_upper = frac(3, 18, &is_purple);
    gold > 0.15 && purple_cards > 0.28 && purple_upper < 0.08
}

fn rgb_to_hsv(r: u8, g: u8, b: u8) -> (f32, f32, f32) {
    let (r, g, b) = (r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d == 0.0 {
        0.0
    } else if max == r {
        ((g - b) / d).rem_euclid(6.0) / 6.0
    } else if max == g {
        ((b - r) / d + 2.0) / 6.0
    } else {
        ((r - g) / d + 4.0) / 6.0
    };
    let s = if max == 0.0 { 0.0 } else { d / max };
    (h, s, max)
}

/// Where the set starts, in seconds, given per-second `is_cs` flags for the
/// frames at `t0 + i`. `None` if no character-select run was seen at all.
///
/// Flags are grouped into runs (gaps up to `merge_gap` s bridged — the roster
/// flickers off while a player picks a palette); runs with fewer than
/// `MIN_RUN` flagged seconds are ignored; the last remaining run is the one
/// leading into game 1 (see the stray rule below). The start
/// is that run's start, but never more than `max_preroll` s before its end, so
/// a station that idled on character select doesn't drag the clip with it.
pub fn start_from_flags(
    flags: &[bool],
    t0: f64,
    merge_gap: usize,
    max_preroll: f64,
) -> Option<f64> {
    let mut runs: Vec<(usize, usize, usize)> = Vec::new(); // (start, end, flagged count)
    for (i, _) in flags.iter().enumerate().filter(|(_, &f)| f) {
        match runs.last_mut() {
            Some(r) if i - r.1 <= merge_gap + 1 => {
                r.1 = i;
                r.2 += 1;
            }
            _ => runs.push((i, i, 1)),
        }
    }
    // The LAST run leads into game 1. A short last run (under `SOLID_RUN`
    // seconds) that follows a solid run within `STRAY_WINDOW` s is a stray —
    // the loading flash at the start of the game — so fall back to that run.
    let real: Vec<(usize, usize, usize)> = runs.iter().copied().filter(|r| r.2 >= MIN_RUN).collect();
    let last = *real.last()?;
    let (rs, re, _) = if last.2 < SOLID_RUN {
        real.iter()
            .rev()
            .skip(1)
            .find(|r| r.2 >= SOLID_RUN && last.0 - r.1 <= STRAY_WINDOW)
            .copied()
            .unwrap_or(last)
    } else {
        last
    };
    Some((t0 + rs as f64).max(t0 + re as f64 - max_preroll))
}

/// Like `start_from_flags`, but for sets with no journal: the FIRST solid run
/// in the window leads into game 1 (the window begins after the previous set
/// ended, so nothing earlier can belong to another set).
pub fn first_run_start(flags: &[bool], t0: f64, merge_gap: usize, max_preroll: f64) -> Option<f64> {
    let mut runs: Vec<(usize, usize, usize)> = Vec::new();
    for (i, _) in flags.iter().enumerate().filter(|(_, &f)| f) {
        match runs.last_mut() {
            Some(r) if i - r.1 <= merge_gap + 1 => {
                r.1 = i;
                r.2 += 1;
            }
            _ => runs.push((i, i, 1)),
        }
    }
    let (rs, re, _) = runs.into_iter().find(|r| r.2 >= SOLID_RUN)?;
    Some((t0 + rs as f64).max(t0 + re as f64 - max_preroll))
}

/// Fewest flagged seconds that count as a real character-select screen.
pub const MIN_RUN: usize = 3;
/// A run at least this long can't be a stray look-alike frame cluster.
pub const SOLID_RUN: usize = 8;
/// How close (s) a short run must be after a solid one to count as its stray.
pub const STRAY_WINDOW: usize = 60;

/// Mean absolute difference between two tiny frames (0 = identical).
pub fn frame_diff(a: &[u8], b: &[u8]) -> f32 {
    let n = a.len().min(b.len()).max(1);
    a.iter().zip(b).map(|(&x, &y)| (x as f32 - y as f32).abs()).sum::<f32>() / n as f32
}

/// Where the post-set "<CHARACTER> WINS" results screen appears — the end of a
/// set with no journal to say when its last game finished.
///
/// That screen is frozen (frame difference ≈ 0) and arrives ~9 s after the
/// last game ends, straight out of gameplay (busy frames). So: the FIRST onset
/// in `[min_t, max_t]` where ≥ `STATIC_LEN` seconds of near-zero motion begin
/// right after a busy stretch, and which isn't a frozen select screen. First,
/// not last: the next set's screens come after it. Returns the onset (seconds).
pub fn end_from_frames(frames: &[Vec<u8>], t0: f64, min_t: f64, max_t: f64) -> Option<f64> {
    if frames.len() < 2 {
        return None;
    }
    let cs: Vec<bool> = frames.iter().map(|f| is_char_select(f)).collect();
    let diffs: Vec<f32> = frames.windows(2).map(|w| frame_diff(&w[0], &w[1])).collect();
    for i in 15..diffs.len().saturating_sub(STATIC_LEN - 1) {
        let t = t0 + i as f64;
        if t < min_t || t > max_t {
            continue;
        }
        let win = &diffs[i..i + STATIC_LEN];
        let still = win.iter().all(|&d| d < STILL_DIFF)
            && (win.iter().sum::<f32>() / STATIC_LEN as f32) < STILL_MEAN;
        let busy_before = diffs[i - 15..i].iter().sum::<f32>() / 15.0 > BUSY_DIFF;
        let on_select = cs[i..(i + STATIC_LEN).min(cs.len())].iter().filter(|&&c| c).count() * 2 > STATIC_LEN;
        if still && busy_before && !on_select {
            return Some(t);
        }
    }
    None
}

/// Seconds of stillness that make a results screen.
pub const STATIC_LEN: usize = 20;
/// A frozen-looking second differs from the last by less than this. Some
/// capture setups leave a faint periodic shimmer (diff 2–6) on the results
/// screen, so this is loose; gameplay sits around 20–40.
pub const STILL_DIFF: f32 = 8.0;
/// ...and the stretch as a whole averages under this.
pub const STILL_MEAN: f32 = 5.0;
/// The seconds before a results screen are gameplay: this busy on average.
pub const BUSY_DIFF: f32 = 12.0;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_start_bridges_gaps_and_ignores_older_and_stray_runs() {
        // 30 s old run, then the real run (with a 9 s hole), then a 3 s stray look-alike.
        let mut f = vec![false; 260];
        for i in 10..40 {
            f[i] = true;
        }
        for i in 100..110 {
            f[i] = true;
        }
        for i in 119..140 {
            f[i] = true;
        }
        for i in 180..184 {
            f[i] = true;
        }
        let s = start_from_flags(&f, 1000.0, 20, 600.0).unwrap();
        assert_eq!(s, 1100.0);
    }

    #[test]
    fn preroll_cap_is_measured_from_the_end_of_the_run() {
        let mut f = vec![false; 400];
        for i in 50..300 {
            f[i] = true;
        }
        let s = start_from_flags(&f, 0.0, 20, 45.0).unwrap();
        assert_eq!(s, 299.0 - 45.0);
    }

    #[test]
    fn results_onset_follows_gameplay() {
        let busy = |k: u8| vec![k; FRAME_W * FRAME_H * 3];
        // 40 alternating busy frames (gameplay), then 30 identical frames (results).
        let mut frames = Vec::new();
        for i in 0..40 {
            frames.push(busy(if i % 2 == 0 { 20 } else { 120 }));
        }
        for _ in 0..30 {
            frames.push(busy(60));
        }
        let t = end_from_frames(&frames, 500.0, 0.0, 10_000.0).unwrap();
        assert_eq!(t, 540.0);
        // all still, nothing busy before it -> not a results screen
        assert!(end_from_frames(&vec![busy(60); 60], 0.0, 0.0, 1e9).is_none());
    }

    #[test]
    fn none_without_select() {
        assert!(start_from_flags(&[false; 50], 0.0, 20, 90.0).is_none());
    }

    #[test]
    fn solid_frames_are_not_select() {
        assert!(!is_char_select(&vec![0u8; FRAME_W * FRAME_H * 3]));
        assert!(!is_char_select(&vec![255u8; FRAME_W * FRAME_H * 3]));
    }
}
