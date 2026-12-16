# Replay review

`replay-review` reads whole Rivals 2 replays and writes a VOD-review-style
report: kills and deaths, openings and where they started (neutral,
scramble, shield, getup, landing, ledge / offstage), why your openings ended,
what you did when you could act inside his, combo DI per move for both
players, landings, recoveries and edgeguards, DI, techs, ledge options, and
punishes that were on the table.

```bash
cargo run --release -p station-core --bin replay-review -- \
    --me 'JUGZ!' --from 2026-12-12_17-27 --to 2026-12-12_17-36 \
    --calibrate <more replays> --out review.md --json review.json <replay folder or files>
```

- `--me` is your in-game tag or online name (default: the online name seen in
  the most replays).
- `--from` / `--to` filter on the timestamp the game puts at the start of each
  replay's file name.
- `--calibrate` adds replays that aren't reported on, only used to learn how
  far each move reaches (more games = tighter, more trustworthy suggestions).
- Games are grouped into sets by opponent and the game's own set count.
- Schemas for game builds the app doesn't bundle are fetched from Sandbert's
  Space; set `RIVALS_SCHEMA_CACHE` to a folder to cache them.

Other tools: `--example timeline_csv <file>` dumps every frame of every
fighter as CSV; `--example dump_entities <file> <from> <to> <type>...` dumps
raw decoded entities (e.g. `fleet burnette rivalsplayerentity`) as JSON.

Each game takes ~5 s of CPU to decode (every 10-second chunk, 60 records per
second). The rules behind each judgement and their confidence are in
[review-knowledge.md](review-knowledge.md).

The generated report is the evidence, not the review. A written review (like
the Galvan one) follows the structure in
[review-knowledge.md § How a review is put together](review-knowledge.md#how-a-review-is-put-together):
findings with a count, a cost and a replacement; the phases (neutral,
advantage, disadvantage, recovery); why openings against you run long, why
yours end early, and DI mixups; then stock by stock, fix this first, exploit
next game, keep doing and practice, each with a clip.

## Watching the moments back

`--clips FILE` writes every moment the report cites (replay file, frame,
replay and game time). `tools/clips/render-clips.mjs` turns them into GIFs
with [Sandbert's Space](https://github.com/sillypears/Sandbert-s-Basement)
(by sillypears, used with permission) as the renderer: the stage view with
both fighters, DI fans and the player cards, from 3 s before to 1.5 s after
each moment.

```bash
git clone https://github.com/sillypears/Sandbert-s-Basement ~/src/sandberts-space
cargo run --release -p station-core --bin replay-review -- ... --out reviews/set.md --clips reviews/set-clips.json <replays>
node tools/clips/render-clips.mjs --site ~/src/sandberts-space \
    --clips reviews/set-clips.json --review reviews/my-notes.md --link
```

- With `--review`, only the moments that file mentions are rendered. It
  understands "G1 replay 1:56 (game 1:27)", "replay 13:02" and "1:46 (game
  1:17)" in a list after a G1 reference. `--link` adds a `[clip](clips/…gif)`
  after each one, and running it again doesn't add the link twice. Without
  `--review`, every cited moment is rendered.
- An HTML review works too: each `<figure data-clip="G1 replay 1:56 (game
  1:27)">` gets its GIF as `<img class="clip">`, with optional `data-before`,
  `data-after` and `data-speed` (e.g. `0.5`) for that figure. The GIFs sit in
  the page, so the review reads like a VOD breakdown (see the Galvan review for
  an example layout).
- `--before` / `--after` (seconds), `--speed` (default 1; slowed clips use
  every game frame, so half speed stays smooth), `--fps` (default 30),
  `--width` (default 960 px), and `--only 'G1 replay 1:56'` to render a single
  moment.
- A label in the corner of each clip shows the game, the speed and the time to
  the cited moment, and turns gold at that moment.
- It needs Node 22+, Chrome (`--chrome PATH` or `$CHROME`) and ffmpeg. The site
  and the replays are served on 127.0.0.1 to a headless Chrome whose host
  resolver can't reach any other host, so nothing leaves the machine.
- Clips go in `clips/` next to the review (inside the git-ignored `reviews/`).
  Each one is about 1–2 MB.

### One file to pass around

```bash
node tools/clips/bundle-review.mjs reviews/2026-12-12-vs-OPPONENT/index.html
```

writes `reviews/2026-12-12-vs-OPPONENT.html`, a single page with nothing
beside it to keep. Each GIF becomes a looping H.264 video inside the page
(about a sixth of the size, with controls to pause and scrub), and links to
local Markdown files such as `data.md` become a section at the end of the
page. The Galvan review went from 33 MB of GIFs to one 6.5 MB file. `--gif`
puts the GIFs in as they are instead, `--crf` sets video quality (default 23,
lower is better) and `--out` names the file. It warns about any link still
pointing at a local file. It names other players, so think before sharing it.

## Across games: punishes and shield (`--punish`)

```bash
replay-review --punish --me jugeeya --history reviews/punish-history.jsonl \
    --out reviews/<date>-punish-shield/data.md --clips reviews/<date>-punish-shield/clips.json REPLAYS_DIR
```

writes one report over every game given (only the games where `--me`
played their most-played character), instead of one per set. It measures
frame data from the replays themselves (`station_core::punish_review`):

- **Startup** of every move: the `StateTimer` its hits, shield hits and grabs
  connect on, plus one (the earliest value seen on at least 5% of them).
  For Fleet this matches dragdown's numbers on every move but D-strong
  (17 measured, 16 listed).
- **Reach**: the 90th percentile of horizontal distance, and the 5th–95th
  of height, when a move connected on its first three active frames.
- **Last active frame** (the latest `StateTimer` its hits connect on), so a
  move with a late hitbox isn't called punishable when that hitbox would
  hit the shield-dropper.
- **Jumpsquat** (`JumpSquat` state length), run and air speed.

On that it reports:

- **Your moves on his shield**: advantage measured per instance (the frame he
  left shieldstun minus the frame you could act), how often one of his
  out-of-shield options (grab, or jump + aerial at his measured speeds) came
  out first and reached, and how often he actually punished. For aerials:
  advantage by how many frames you were still airborne after the hit, by
  fast fall, and by spacing. Then what you did next, and what he did.
- **His moves on your shield**: the same from your side: when you had a true
  punish, whether you took it before he could act, hit him late, or let him
  go, and what you did instead.
- **Your hits**: advantage on hit (end of his hitstun minus your first free
  frame) by move and percent, true follow-up rates and with what. When
  there was none, which moves would have connected before he could act from
  where you stood, and with a dash or drift first. Hits into knockdown are
  left out as tech chases.
- **Since the last run**: `--history FILE` appends the headline numbers as a
  JSON line and compares with the last run over a different date range.

The citations work with `render-clips` like a set review's; each game counts
as its own set (`S<k>-G1`), so figures use `G1 replay m:ss (game m:ss)`.

## What the replay data holds

Per fighter, per frame (60 Hz), straight from the game's own netcode state:

- position, velocity, knockback velocity, grounded, facing
- percent (`HitData.Damage`), stocks, set wins (player entity)
- engine state (`State`, 0–99) and the **animation playing**
  (`FrameStartAnimation`, e.g. `AN_Fle_FAir`), which is how moves are named;
  move phase (`Window`, `WindowTimer`), state timer
- hitpause remaining, hitstun duration, who last hit you, with which attack
  id and for how much, and which entity's hitbox it was (fighter vs projectile)
- **inputs**: buttons held and the last six left-stick positions, the right
  stick, and the stick angle stored at hitpause, so DI is measured, not guessed
- shield HP, intangibility / invulnerability frames, landing lag, ledge-grab
  counts, airdodge, double jumps used, stamina and character-specific fields
- game state: stage, gameplay frame, match end, rule set (incl. DI/drift-DI
  settings), the player match stats the game keeps (KOs, damage, parries…)
- the visual effects the game spawned (`rivalsvfxentity`), which is how fast
  falls, crouch cancels, SDI and the kill spark / critical-hit flash are read

Much of how to read these comes from sillypears' Sandbert's Space viewer
([source](https://github.com/sillypears/Sandbert-s-Basement), format notes in
[replay_docs](https://github.com/sillypears/replay_docs)), used with
permission: the state and attack enum names (read from the game's executable
and now included in the bundled schemas), the DI read and the game's DI
limit/rotation formulas, the clock starting at gameplay frame 100, and the
effect names above.

## What it can't tell us

- **Hitboxes and hurtboxes.** Which move *would* have hit is estimated from
  where opponents were when your moves that did hit were started (a 2D box per
  move, learned from your own games), not from the game's hitbox data. It
  knows nothing about disjoints, intangibility on specific frames, or hitbox
  shape.
- **Intent and reaction time.** A 12-frame landing-lag window is listed as a
  missed punish even though nobody reacts in 12 frames; the tool can't tell a
  read from a reaction, or whether you were baiting.
- **Your screen.** Online replays are a synced simulation; they don't show the
  rollback / delay each player actually saw, and `Ping` is only a number.
- **Exact replay-player timestamps.** Times are given as replay time (from the
  start of the file, which includes loading and the intro) and game time
  (the match clock's elapsed time, from gameplay frame 100). Which one the in-game replay scrubber shows hasn't been checked
  against the game.
- **Projectiles by name.** A hit from an arrow or a reflected shot is labelled
  `<move> (projectile)` from the game's attack id; the article entities
  themselves (and reflected-projectile ownership) aren't decoded yet.
- **Older replays.** Only game builds whose schema is bundled or on Sandbert's
  Space decode (1.7.5–1.8.2 at the time of writing; 1.8.2 changed only the
  protocol id, so it reuses the 1.8.1 schema); replays from before 1.7.5
  can't be read.
- **Button presses as such.** The replay holds the game's input history
  (buttons held, the last six stick positions), not the raw controller stream:
  replay_docs found the raw per-frame input blobs aren't saved in `.rpl` files.
  DI and fast falls are read from state and effects, which is reliable; exact
  input timing (e.g. how early a tech was pressed) is not.
- **DI Assist** is a player setting the replay doesn't store.
