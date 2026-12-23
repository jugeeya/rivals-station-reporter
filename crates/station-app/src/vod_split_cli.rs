//! `rivals-vod-split` — the VOD Splitter without the window.
//!
//! Compiles the exact same engine modules the GUI screen uses (`vodsplit/*`),
//! so the cuts are identical: start.gg set times, overlaid with this
//! station's own measured journals (`<out dir>/sets/set_*.json`), padded and
//! stream-copied with ffmpeg.
//!
//! Dry run by default (prints the clip table); pass `--split` to cut.

#[allow(dead_code)]
mod vodsplit;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use vodsplit::{clip, ffmpeg, refine, set_files, sets};

const USAGE: &str = "\
rivals-vod-split — cut a station's full recording into one clip per set

USAGE:
  rivals-vod-split --event <start.gg event URL|slug> --vod <file> [options]

REQUIRED:
  --event <url|slug>     e.g. https://www.start.gg/tournament/the-hangout-7-1/event/rivals-of-aether-ii-singles
  --vod <file>           the station's full recording

OPTIONS:
  --station <n>          only sets played at this start.gg station (default: all)
  --tournament <name>    clip name prefix, e.g. \"The Hangout #7\" (default: start.gg's name)
  --start <time>         when the recording started, local time \"YYYY-MM-DD HH:MM:SS\".
                         Default: parsed from an OBS-style filename, else the file's
                         ffprobe creation_time tag.
  --sets-dir <dir>       station set journals (the out dir or its sets/ folder).
                         Default: this app's own <config>/matchlogger-out/sets
  --pre <secs>           pad before each clip (default 2)
  --post <secs>          pad after each clip (default 8)
  --out <dir>            output folder (default: <vod dir>/clips)
  --split                actually cut the clips with ffmpeg (default: dry run)
  --script <file>        also write a runnable ffmpeg shell script
  --csv <file>           also write the LosslessCut CSV
  --only <text>          only clips whose name contains this text (case-insensitive)
  --include-unassigned   with --station, also take sets that have no station on start.gg
  --detect               EXPERIMENTAL: for sets with no journal, look for the start/end in the
                         footage itself (character select / results screen). Cascades when one
                         set is misread — check every clip. Default: keep start.gg times.
  --no-refine            keep the raw journal / start.gg times (see below)
  --max-preroll <secs>   longest character-select lead-in to keep (default 45)

REFINE (default on): journal times are game-1-END and finalize-time, which put
clips minutes late. For journaled sets the CLI instead ends at the last game's
end + --post, and starts at the character-select screen found by scanning the
video back from game 1's end. Sets without a journal keep their start.gg times
and are marked `~` — copy that station's `sets` folder over and pass --sets-dir.
  -h, --help
";

struct Args {
    event: String,
    vod: PathBuf,
    station: Option<i64>,
    tournament: Option<String>,
    start: Option<String>,
    sets_dir: Option<PathBuf>,
    pre: f64,
    post: f64,
    out: Option<PathBuf>,
    split: bool,
    script: Option<PathBuf>,
    csv: Option<PathBuf>,
    only: Option<String>,
    refine: bool,
    max_preroll: f64,
    include_unassigned: bool,
    detect: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut it = std::env::args().skip(1);
    let (mut event, mut vod) = (None, None);
    let mut a = Args {
        event: String::new(),
        vod: PathBuf::new(),
        station: None,
        tournament: None,
        start: None,
        sets_dir: None,
        pre: 2.0,
        post: 8.0,
        out: None,
        split: false,
        script: None,
        csv: None,
        only: None,
        refine: true,
        max_preroll: 45.0,
        include_unassigned: false,
        detect: false,
    };
    while let Some(flag) = it.next() {
        let mut val = |name: &str| it.next().ok_or_else(|| format!("{name} needs a value"));
        match flag.as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                std::process::exit(0);
            }
            "--event" => event = Some(val("--event")?),
            "--vod" => vod = Some(PathBuf::from(val("--vod")?)),
            "--station" => {
                a.station = Some(val("--station")?.parse().map_err(|_| "--station must be a number")?)
            }
            "--tournament" => a.tournament = Some(val("--tournament")?),
            "--start" => a.start = Some(val("--start")?),
            "--sets-dir" => a.sets_dir = Some(PathBuf::from(val("--sets-dir")?)),
            "--pre" => a.pre = val("--pre")?.parse().map_err(|_| "--pre must be a number")?,
            "--post" => a.post = val("--post")?.parse().map_err(|_| "--post must be a number")?,
            "--out" => a.out = Some(PathBuf::from(val("--out")?)),
            "--split" => a.split = true,
            "--script" => a.script = Some(PathBuf::from(val("--script")?)),
            "--csv" => a.csv = Some(PathBuf::from(val("--csv")?)),
            "--only" => a.only = Some(val("--only")?),
            "--no-refine" => a.refine = false,
            "--include-unassigned" => a.include_unassigned = true,
            "--detect" => a.detect = true,
            "--max-preroll" => {
                a.max_preroll = val("--max-preroll")?.parse().map_err(|_| "--max-preroll must be a number")?
            }
            other => return Err(format!("unknown option {other}")),
        }
    }
    a.event = event.ok_or("--event is required")?;
    a.vod = vod.ok_or("--vod is required")?;
    Ok(a)
}

fn config_dir() -> PathBuf {
    std::env::var_os("RSR_CONFIG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            dirs::config_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join("io.github.jugeeya.rivals-station-reporter")
        })
}

/// ffprobe's container `creation_time` tag, as epoch seconds.
fn ffprobe_creation_epoch(vod: &Path) -> Option<i64> {
    let out = std::process::Command::new("ffprobe")
        .args(["-v", "error", "-show_entries", "format_tags=creation_time", "-of", "default=nw=1:nk=1"])
        .arg(vod)
        .output()
        .ok()?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    chrono::DateTime::parse_from_rfc3339(&s).ok().map(|d| d.timestamp())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}\n\n(run with --help for usage)");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let a = parse_args()?;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;

    let slug = sets::parse_slug(&a.event).ok_or("couldn't read an event slug from --event")?;
    eprintln!("Fetching sets for {slug} …");
    let mut ev = rt.block_on(sets::fetch_sets(slug))?;
    eprintln!("  {} completed sets in {} / {}", ev.sets.len(), ev.tournament_name, ev.event_name);
    if !ev.skipped.is_empty() {
        eprintln!(
            "  WARNING: {} more sets have no start/completion time on start.gg and can't be placed: {}",
            ev.skipped.len(),
            ev.skipped.join(", ")
        );
    }

    // Station journals → exact edges where this station measured them.
    let cfg = config_dir();
    let dir = match &a.sets_dir {
        Some(p) => set_files::normalize_picked_dir(p.clone()),
        None => set_files::default_sets_dir(&cfg, ""),
    };
    let local = set_files::load_sets_dir(&dir);
    let links: HashMap<String, String> = set_files::hub_links(&cfg.join("hub-state.json"));
    let merged = if local.is_empty() {
        0
    } else {
        set_files::overlay_times(&mut ev.sets, &local, &links)
    };
    eprintln!("  {} journals in {} → {merged} sets with station-measured times", local.len(), dir.display());

    // When did the recording start?
    let name = a.vod.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let rec_epoch = if let Some(s) = &a.start {
        clip::parse_local_datetime(s)
            .ok_or("--start must look like 2026-12-05 16:25:00")?
            .timestamp()
    } else if let Some(dt) = clip::parse_obs_filename(&name) {
        eprintln!("  recording start from filename: {}", clip::format_local(dt));
        dt.timestamp()
    } else if let Some(t) = ffprobe_creation_epoch(&a.vod) {
        eprintln!("  recording start from container creation_time (check it!)");
        t
    } else {
        return Err("can't tell when the recording started — pass --start \"YYYY-MM-DD HH:MM:SS\"".into());
    };
    let rec_local = chrono::DateTime::from_timestamp(rec_epoch, 0)
        .map(|d| clip::format_local(d.with_timezone(&chrono::Local)))
        .unwrap_or_default();
    eprintln!("  recording started (local): {rec_local}");

    let dur = rt.block_on(ffmpeg::duration(a.vod.clone()));
    if let Some(d) = dur {
        eprintln!("  recording length: {}", clip::clock(d));
    }
    let tournament = a.tournament.clone().unwrap_or(ev.tournament_name.clone());
    // One (set, clip) pair per set, same station filter as build_clips.
    let mut pairs: Vec<(sets::SetInfo, clip::Clip)> = Vec::new();
    let mut no_station: Vec<String> = Vec::new();
    for set in &ev.sets {
        if let Some(want) = a.station {
            let ok = set.station == Some(want) || (a.include_unassigned && set.station.is_none());
            if !ok {
                if set.station.is_none() {
                    no_station.push(clip::set_title(set, &tournament));
                }
                continue;
            }
        }
        let built = clip::build_clips(std::slice::from_ref(set), None, rec_epoch, a.pre, a.post, dur, &tournament);
        if let Some(c) = built.into_iter().next() {
            pairs.push((set.clone(), c));
        }
    }

    // Refine journaled sets against the footage.
    let mut notes: Vec<String> = vec![String::new(); pairs.len()];
    if a.refine {
        let game_ends = set_files::game_ends_by_window(&local);
        let ends_of = |s: &sets::SetInfo| -> Option<&[i64]> {
            if s.precise { game_ends.get(&(s.started_at, s.completed_at)).copied() } else { None }
        };
        let last_ends: Vec<i64> = pairs.iter().filter_map(|(s, _)| ends_of(s).map(|g| *g.last().unwrap())).collect();
        let mut prev_end: Option<f64> = None; // refined end of the previous clip on this VOD
        for (i, (set, c)) in pairs.iter_mut().enumerate() {
            if let Some(g) = ends_of(set) {
                let (g1, glast) = (g[0], *g.last().unwrap());
                let g1_off = (g1 - rec_epoch) as f64;
                let prev = last_ends.iter().copied().filter(|&e| e < g1).max();
                let lo = match prev {
                    Some(p) => ((p - rec_epoch) as f64 + 15.0).max(0.0),
                    None => (g1_off - 900.0).max(0.0),
                }
                .min(g1_off);
                let span = (g1_off - lo + 2.0).max(1.0);
                eprintln!("  refining {} (journal; scan {} → {}) …", c.name, clip::clock(lo), clip::clock(g1_off));
                let frames = rt.block_on(ffmpeg::scan_frames(a.vod.clone(), lo, span))?;
                let flags: Vec<bool> = frames.iter().map(|f| refine::is_char_select(f)).collect();
                c.end = ((glast - rec_epoch) as f64 + a.post).min(dur.unwrap_or(f64::MAX));
                match refine::start_from_flags(&flags, lo, 20, a.max_preroll) {
                    Some(t) => {
                        c.start = (t - a.pre).max(0.0);
                        notes[i] = " ✓".into();
                    }
                    None => {
                        c.start = (g1_off - 180.0).max(0.0);
                        notes[i] = " ⚠ no character select found — start is a guess, check it".into();
                    }
                }
                c.precise = true;
                prev_end = Some(c.end);
                continue;
            }

            if !a.detect {
                notes[i] = " ~ start.gg times (no journal; --detect is experimental)".into();
                continue;
            }
            // No journal: start.gg click times only bound where to look. The
            // footage supplies the edges — the character-select run for the
            // start, the frozen "WINS" results screen for the end.
            let click_start = (set.started_at - rec_epoch) as f64;
            let click_end = (set.completed_at - rec_epoch) as f64;
            let lo = match prev_end {
                Some(p) => p + 10.0,
                None => click_start - 600.0,
            }
            .max(0.0)
            .min(click_end);
            let hi = (click_end + 270.0).min(dur.unwrap_or(f64::MAX));
            eprintln!("  refining {} (video only; scan {} → {}) …", c.name, clip::clock(lo), clip::clock(hi));
            let frames = rt.block_on(ffmpeg::scan_frames(a.vod.clone(), lo, (hi - lo).max(1.0)))?;
            let flags: Vec<bool> = frames.iter().map(|f| refine::is_char_select(f)).collect();
            let start = refine::first_run_start(&flags, lo, 20, a.max_preroll);
            let end = refine::end_from_frames(&frames, lo, start.unwrap_or(lo) + 60.0, click_end + 240.0);
            match (start, end) {
                (Some(s), Some(e)) => {
                    c.start = (s - a.pre).max(0.0);
                    c.end = (e + 1.0).min(dur.unwrap_or(f64::MAX));
                    notes[i] = " ✓ (video-detected)".into();
                }
                (s, e) => {
                    if let Some(s) = s {
                        c.start = (s - a.pre).max(0.0);
                    }
                    if let Some(e) = e {
                        c.end = (e + 1.0).min(dur.unwrap_or(f64::MAX));
                    }
                    notes[i] = format!(
                        " ⚠ {}{} not found in the video — kept start.gg time, check it",
                        if s.is_none() { "start" } else { "" },
                        if e.is_none() { if s.is_none() { " & end" } else { "end" } } else { "" }
                    );
                }
            }
            c.precise = true;
            prev_end = Some(c.end);
        }
    }
    let mut clips: Vec<clip::Clip> = Vec::new();
    let mut kept_notes: Vec<String> = Vec::new();
    for ((_, c), n) in pairs.into_iter().zip(notes) {
        clips.push(c);
        kept_notes.push(n);
    }
    if let Some(o) = &a.only {
        let o = o.to_lowercase();
        let (mut c2, mut n2) = (Vec::new(), Vec::new());
        for (c, n) in clips.into_iter().zip(kept_notes) {
            if c.name.to_lowercase().contains(&o) {
                c2.push(c);
                n2.push(n);
            }
        }
        clips = c2;
        kept_notes = n2;
    }
    if !no_station.is_empty() {
        eprintln!("  NOTE: {} sets have no station on start.gg, so --station skipped them (they may be on this recording):", no_station.len());
        for n in &no_station {
            eprintln!("    {n}");
        }
    }
    if clips.is_empty() {
        return Err("no sets from that station fall inside this recording — check --station and --start".into());
    }

    println!("{:>3}  {:>9} {:>9} {:>6}  {}", "#", "start", "end", "len", "name");
    for (i, c) in clips.iter().enumerate() {
        let flags = format!(
            "{}{}",
            if c.precise && !a.refine { " ⏱" } else { "" },
            if c.is_too_long() { "  !! UNUSUALLY LONG — check the end time" } else { "" }
        );
        println!("{:>3}  {:>9} {:>9} {:>6}  {}{}{}", i + 1, clip::clock(c.start), clip::clock(c.end), clip::clock(c.len()), c.name, flags, kept_notes[i]);
    }
    let precise = clips.iter().filter(|c| c.precise).count();
    println!("\n{} clips, {precise} with station-measured times (⏱), {} from start.gg click times", clips.len(), clips.len() - precise);

    let vod_name = name.clone();
    if let Some(p) = &a.csv {
        std::fs::write(p, clip::export_csv(&clips)).map_err(|e| e.to_string())?;
        eprintln!("wrote {}", p.display());
    }
    if let Some(p) = &a.script {
        std::fs::write(p, clip::export_script(&clips, &vod_name, false)).map_err(|e| e.to_string())?;
        eprintln!("wrote {}", p.display());
    }

    if !a.split {
        println!("DRY RUN — pass --split to cut these with ffmpeg.");
        return Ok(());
    }
    let out = a.out.clone().unwrap_or_else(|| ffmpeg::default_out_dir(&a.vod));
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let mut failed = 0;
    for (i, c) in clips.iter().enumerate() {
        eprint!("[{}/{}] {} … ", i + 1, clips.len(), c.name);
        match rt.block_on(ffmpeg::cut(a.vod.clone(), out.clone(), c.filename(), c.start, c.len())) {
            Ok(_) => eprintln!("ok"),
            Err(e) => {
                eprintln!("FAILED: {e}");
                failed += 1;
            }
        }
    }
    eprintln!("done → {} ({failed} failed)", out.display());
    if failed > 0 {
        std::process::exit(2);
    }
    Ok(())
}
