# Rivals 2 review knowledge

What `replay-review` (and a human reviewer) leans on to judge decisions from a
replay. Numbers come from dragdown.wiki unless marked **measured** (read out of
replays by the decoder) or **general** (platform-fighter knowledge that isn't
Rivals 2–specific). Frame counts are at 60 fps.

Sources (dragdown.wiki, read 2026-12-12):
[System Mechanics / Hitting the Opponent](https://dragdown.wiki/wiki/RoA2/System_Mechanics/Hitting_the_Opponent),
[Defense](https://dragdown.wiki/wiki/RoA2/System_Mechanics/Defense),
[Ledge](https://dragdown.wiki/wiki/RoA2/System_Mechanics/Ledge),
[Knockdown](https://dragdown.wiki/wiki/RoA2/System_Mechanics/Knockdown),
[Aerial Movement](https://dragdown.wiki/wiki/RoA2/System_Mechanics/Aerial_Movement),
[Universal Strategy](https://dragdown.wiki/wiki/RoA2/Universal_Strategy),
[Fleet/Data](https://dragdown.wiki/wiki/RoA2/Fleet/Data),
[Burnette/Data](https://dragdown.wiki/wiki/RoA2/Burnette/Data),
and the character pages for Wrastor, Etalus, Loxodont, Zetterburn, Kragg, Absa,
Galvan, Clairen. Some pages were only partly readable; gaps are noted.

Rules marked **game (via Sandbert's Space)** come from sillypears'
[Sandbert's Space](https://sandberts.space) replay viewer
([source](https://github.com/sillypears/Sandbert-s-Basement), `index.html`,
`rivals-replay.js`; format notes in
[replay_docs](https://github.com/sillypears/replay_docs)), which traced them in
the game's executable. Used with the author's permission.

## Getting hit

- **Hitpause**: `floor(damage × multiplier)`, clamped 3–24 frames. DI, ASDI and
  SDI resolve at the end of hitpause; hitfalling also hangs off it.
- **Knockback**: `K = 3·C·(base + scaling·0.12·percent·255/(weight+150))`.
  `C = 0.8` while crouching (crouch cancel). Grounded downward hits get up to
  1.25× (`G_spike`). Knockback decays 0.54 cm/f² (up to 2× for downward angles).
- **Hitstun**: `floor(K × 4.07/3 × multiplier × hitfall multiplier)`; downward
  hits on airborne targets get 0.75–1×.
- **Tumble** at ≥ 26 cm/f launch speed; light < 13, medium 13–26, heavy ≥ 26.
  Landing in light/medium hitstun cuts it to half (max 8 frames). A successful
  floorhug lands in 4–8 frames.
- **Knockback armor**: heavy hits make the defender ignore light/medium hits for
  the first 10 frames of hitstun; above 45 cm/f, weaker hits are ignored.
- **Wall**: light knockback can't wall tech; a wall bounce needs ≥ 10 cm/f
  horizontally and costs 20% speed.
- **Ledge in hitstun**: in light/medium hitstun, no ledge grab until 30 frames
  of hitstun pass, or hitstun ends + 10.

### DI

- **Survival DI** (general + Universal Strategy): DI rotates the launch angle.
  Hold perpendicular to the launch toward the *long* way to the blast zone:
  for sideways launches (≲ 50° above horizontal), hold **up/in** so it goes
  more vertical; for vertical launches (≳ 65°), hold **left or right** so it
  goes more horizontal. Some ~70° moves are best not DI'd at all.
- **DI limit and rotation** (game, via Sandbert's Space): DI can rotate a
  launch by at most **18°**, up to 24° for launches near straight down (within
  70° of 270°, tapering), **+3° per repeat** of the same attack by the same
  player (`DuplicateAttackCount`, 0–2). The rotation is `max × sin²(angle
  between stick and launch)`, toward the stick, at full strength from 90%
  tilt, and nothing with the stick idle. With DI Assist (a player setting the
  replay doesn't store), a stick within 23° of perpendicular counts as
  perpendicular. DI is applied when hitpause ends; the game reads the stick on
  that frame or the one before. **Measured** in replays: rotations of exactly
  ±18° and ±21° (one repeat) for full perpendicular DI.
- **Critical hit** (game, via Sandbert's Space): the purple "Critical Hit
  Effect" means the launch kills whatever the DI; a "Strong Hit Effect" spark
  marks a strong hit that can still be survived. A critical hit into the ground
  can still be teched.
- **Landing on the DI frame** removes the upward knockback, so the angle can't
  show the DI.
- **Combo DI** (general): at low percent, DI away from or out of the
  attacker's follow-up; DI mixups (holding in vs away) make follow-ups harder
  to confirm. Double-stick SDI helps on multi-hits and spikes.
- Drift DI exists (`DriftDiSetting` in the game state), magnitude not read.
  SDI/ASDI magnitudes weren't on the pages read.

### Fast fall, crouch cancel, SDI, floorhug

The game spawns visual effects for these, and the replay records them
(`rivalsvfxentity.VfxName`, attached to the fighter by `HostEntityIndex`):
`Fastfall`, `Crouch Cancel`, `SSDI`, plus the kill effects above (game, via
Sandbert's Space). A fast fall lasts from its effect until the fighter lands,
gets hit or jumps. A refused floorhug shows as `StateInts[2] == 2` on the hit
frame. Crouch cancelling multiplies knockback by 0.8 (wiki).

## Defense

- **Shield**: 50 HP, decays 0.208/f while held, regenerates 0.033/f.
  Shieldstun `0.8·damage + 1 + E` (min 2). Pushback `(0.8·damage + 2)·M`.
- **Parry**: active frames 6–13 against hitboxes (3–13 against projectiles);
  a successful parry gives 20 hitpause frames and 74 frames of invincibility.
  Parry-stun duration on the Defense page is internally inconsistent
  (40 base vs. a 40–100 distance scaling); in replays it is
  state 61 and its length is **measured** per event.
- **Airdodge**: intangible frames 3–17, 20 frames of endlag.
- **Tech**: input during hitpause gives a 20-frame window, otherwise 40; tech
  window 20 then a 20-frame lockout. A missed tech is a knockdown (state 47)
  followed by a getup option (neutral getup, roll, getup attack/special), all
  of which can be read and punished.

## Ledge

- Ledge grab takes 7 frames, then 29 frames of hang; at most 3 intangible
  hangs before landing (regrab limit).
- Ledge options: getup (stand), roll, jump, attack, special, drop (+ double
  jump / aerial / recovery). A good mix matters more than any one option:
  if one option dominates, the opponent can sit on its timing (general).
  Fleet's ledge attack occupies the ledge frames 1–30 (intangible 1–31),
  ledge special 1–32 intangible.

## Neutral, punish, edgeguarding (general)

- **Opening / conversion**: a string of hits until the defender has been
  free (out of hitstun, tumble, knockdown, getup) for 45 frames, the attacker
  gets hit, or a stock is lost. Openings won ≈ neutral wins. *Openings per
  kill* and *damage per opening* measure how well neutral wins are cashed in.
- **Whiff punishing**: landing lag and endlag after a whiffed move are the
  cleanest openings. Fast grounded options (jab, grab, tilts, dash attack)
  or a fast aerial out of a short hop are the usual tools.
- **Recovery**: mix timing, height and the use of the wall; predictable
  recoveries (same special from the same place) get edgeguarded.
- **Edgeguarding**: ledgehog, cover the ledge with a lingering hitbox,
  or go out and intercept with a fast aerial; projectile characters can
  cover the high recovery from the stage.

## Fleet (the player)

Weight 85 (light-middle), fall speed 20.6 (fast-fall 24), gravity 0.94 —
floaty, so she gets juggled and dies early off the top; slow-fall (hold jump)
extends air time. Dash 17.0, air speed 11.2. Unique tools: arrows
(F-special wind arrow + tornado with a 140-frame cooldown, D-air/strong/
D-special arrows), N-special items (Rummage / Uh Oh / Wind Chime), stamina
(`StaminaRemaining` in replays).

| Move | Startup | Active | Total / IASA | Landing lag |
|---|---|---|---|---|
| Jab 1 | 6 | 6–7 | 34 / 22 | |
| F-tilt | 11 | 11–13 | 43 / 34 | |
| U-tilt | 11 | 11–22 (multi) | 47 / 40 | |
| D-tilt | 10 | 10–12 | 34 / 29 | |
| Dash attack | 9 | 9–17 | 43 / 41 | |
| F-strong | 22 | 23–30 | 64 / 56 | |
| U-strong | 20 | 21–27 | 66 / 54 | |
| D-strong | 16 | 17–32 | 60 / 51 | |
| N-air | 4 | 4–5 strong, 6–19 weak | 52 / 45 | 9 |
| F-air | 8 | 8–21 (4 hits) | 49 / 45 | 11 |
| B-air | 9 | 9–12 | 42 / 40 | 14 |
| U-air | 12 | 12–15 | 48 / 41 | 13 |
| D-air | 18 | 18, 20+ (arrow) | 68 / 58 | 15 |
| Grab / dash / pivot | 7 / 10 / 10 | | 43 / 53 / 54 | |
| U-special | 11 | 11–12 rise, 30 launch | | |
| D-special | 30 | 31+ arrow | 73 | 22 whiff / 8 hit |
| F-special | 28 | 28–39, tornado 70–129 | 53 | |
| Ledge attack | 29 | 29–31 | 77 | |

**Measured reach** (where the opponent was, relative to Fleet and her facing,
when a move that hit was *started*; 15th–85th percentile over 48 recent games;
regenerated in every report): N-air −57…152 ahead, −114…77 up (tiny, all-round);
B-air −254…61 (behind); F-air 144…359 ahead; F-tilt 241…488 ahead (her
longest grounded poke); D-tilt 140…293; dash attack 152…400; jab 94…235;
U-air 106…289 ahead, up to 317 up; U-tilt 48…290 ahead, up to 250 up.

## Burnette (the opponent in the first review)

Weight 92, fall speed 25 (fast-fall 35), gravity 1.5 (falls fast — combo
food for juggles, hard to keep in the air), dash 18.5, double jump 32.
Mechanic: D-special "shine"/reflector shield with charges, a rewind/afterimage.

| Move | Startup | Active | IASA | Landing lag | Notes |
|---|---|---|---|---|---|
| Jab 1 | 5 | 5–6 | 21 | | |
| D-tilt | 4 | 4–5, 9–10 | 26 | | fast poke, shield pressure with shine |
| U-tilt | 7 | 7–12 | 31 | | |
| F-tilt | 10 | 10–14 | 37 | | |
| Dash attack | 16 | 16–22 | 46 | | slow; punishable |
| F-strong | 15 | 15–18 | 51 | | 11% BK 4.0 KBS 1.11 45° |
| U-strong | 8 | 8–24 (multi) | 52 | | final 9.25 BK 0.85 KBS 85° |
| **D-strong** | 8 | **8–10 and 20–22** | 50 | | two hits, 10% each, 40° — her main side kill move |
| N-air | 6 | 6–9, 14–19 | 43 | 12 | |
| F-air | 5 | 5–7 | 32 | 10 | |
| B-air | 10 | 10–15 | 32 | 12 | 9%, KBS 1.0, 45° — kill move |
| U-air | 5 | 5–10 | 35 | 11 | |
| D-air | 9 | 9–13 | 38 | 12 | sweetspot spike 285° |
| D-special | 5 | 5–8 | 30 | | shine |
| Grab | 7 | 7–8 | 35 | | U-throw/B-throw ignore weight |
| Ledge special | 31 | 31–38, 55–62 | 113 | | two hits |

**Measured** in replays: Burnette's aerial landing lag ran 10–12 frames
(F-air 10, B-air/N-air/D-air 12, U-air 11), matching the wiki, so whiffed
landings are punishable by anything with ≤ 10 frames of startup that's
already in range (Fleet: jab 6, grab 7, N-air 4 + 4 jumpsquat = 8,
dash attack 9, D-tilt 10). **Measured**: jumpsquat is 4 frames for both
Fleet and Burnette.

D-strong's two hits matter for shield play: blocking hit 1 and grabbing out of
shield runs into hit 2 (frames 20–22). **Measured** in the 2026-12-12 set.

## Other characters (startup of key moves)

| Character | Weight | Notes |
|---|---|---|
| Wrastor | 71 | 3 double jumps; strongs air-only; slipstream. Jab 5, F-air 7, B-air 6, U-air 9, D-air 10 |
| Etalus | 106 | Ice / freeze (94 frames), ice armor from charged strongs. Jab 6, D-tilt 7, N-air 6, B-air 8 |
| Loxodont | 110 | Molten charges, meatball. Jab 8, F-tilt 13, U-strong 15 |
| Zetterburn | 95 | Burn (1% per 30 frames ×5), shine 2 frames. Jab 5, D-tilt 6, N-air 5, U-air 7 |
| Kragg | 108 | Rock, pillar. Jab 6, D-tilt 6, N-air 6, B-air 8, F-air 13 |
| Absa | 80 | Floaty (fall 17), cloud setplay. Jab 5, D-tilt 6, F-air 9, D-air 9 |
| Galvan | 104 | Galvanized drills/UFO. Jab 5, U-tilt 6, B-air 7, N-air 8 |
| Clairen | 87 | Tippers (extra stun), No Fun Zone destroys projectiles (incl. Fleet arrows). Jab 6, F-tilt 8, B-air 7, F-air 6 |

## How a review is put together

How human coaches and Melee review tools structure a VOD review, adapted to
what Rivals 2 replays can show. Sources (read 2026-12-13):
[Dignitas, *Making your analysis effective*](https://dignitas.gg/articles/making-your-analysis-effective-a-guide-to-vod-analysis),
SmashWiki's [Directional influence](https://www.ssbwiki.com/Directional_influence),
[Combo](https://www.ssbwiki.com/Combo) and [Neutral game](https://www.ssbwiki.com/Neutral_game),
and [TheMAGI](https://github.com/Bloodshed-Rain/TheMAGI) (Slippi replay
coaching, MIT): its coaching prompt (`src/pipeline/prompt.ts`) and accuracy
rules (`docs/melee-accuracy.md`). The Melee pages describe Melee and the later
Smash games: the ideas carry over, but frame numbers and DI strength come from
the Rivals sections above, never from them.

### What counts as a finding

From TheMAGI, which matches how good human reviewers write:

1. **Not a headline number.** Who won, openings per kill, damage per
   opening, "you died at 130% to U-strong" are evidence, never the finding.
   The player already saw them.
2. **A behaviour in a situation, with a count and a denominator.**
   "From the ledge you dropped and double-jumped 43 of 57 times", never
   "you're predictable on ledge". Cite the timestamps of the clearest
   examples.
3. **Its cost and one replacement.** The measured cost (percent taken from
   the start of the situation to the end of the punish, stocks lost), then
   what to do instead, in which situation, and the **cue** that tells the
   player they're in it.

Rank findings by what they cost in this set. Call something a **habit** only
when it shows up in more than this set (say so with both counts); otherwise
it's "this set: 4 of 5". Fewer, stronger findings beat a long list. Keep
**decision** problems (wrong or predictable option) apart from **execution**
problems (dropped inputs, missed techs): they need different practice. Never
upgrade a measurement: a "chance to punish" is a chance, not a guaranteed
punish; "DI that did nothing" means the stick was along the launch, not that
the player DI'd into the blast zone; a proposed better combo route is the
reviewer's matchup judgement and is labelled as such. Correlation isn't
cause: say what happened, not why, unless the replay shows the why.

### The phases

Every hit belongs to one phase, judged from the defender's point of view
when the opening started. A review walks them in this order, because that's
the order a stock happens in.

**Neutral** (nobody has the advantage; the goal is to start an opening).
- Which tools start my openings, and which of his start his? Count the
  *first hit* of every opening on both sides. One first hit that keeps
  landing on you is a finding.
- What lost me neutral: approaching with the same option, attacking from
  outside my own reach, getting whiff-punished (my endlag or landing lag),
  or getting baited (I committed, he wasn't there)?
- Did he whiff into my range while I could act, and did I punish it?
- Am I fighting at my character's best range? (Fleet: her F-tilt and dash
  attack out-range most grounded pokes; N-air is tiny.)
- Stage control: who has centre, who's being pushed to the ledge.

**Advantage / punish** (I hit him; how much is it worth?).
- Damage and hits per opening, and **why each one ended** (see *Dropped
  conversions* below).
- What DI did he use on my combo starters, and did my follow-up go where he
  went or where he was?
- Kill confirms: at kill percent, did I go for the kill move or keep
  stringing low-knockback hits?
- Juggling, ledge trapping, tech chasing: which of his landing, ledge and
  getup options did I cover, and which did he escape with?
- Edgeguarding: did I go out, cover the ledge, or let him back for free?

**Disadvantage / defense** (he hit me or has position; how do I get out?).
- How long am I held in disadvantage, and why (see *Combo'd too hard*).
- Landing: which option (fast fall, drift away, aerial, airdodge, platform),
  how often, and how often it got punished.
- Ledge: option mix and how often each got punished. One dominant option
  means he can sit on its timing.
- Knockdown: missed techs, then which getup and whether it was covered.
- Shield: what I did out of shield, and whether I got grabbed or broke.
- DI on every hit that mattered (combo DI at low percent, survival DI at
  kill percent), not only the hit that killed.

**Recovery / edgeguard** (offstage, either way).
- Recovery route, height and timing variety; which part got hit.
- Which of my recoveries he intercepted, and with what.
- Deaths with no final hit (didn't make it back) are recovery problems, not
  DI problems.

For each hit you take, the Dignitas question: was it punishing a **habit**,
did it win a **mixup**, or was it an option I didn't expect? And for the
opponent: what did he do repeatedly that I can exploit next game?

### Getting combo'd too hard

An opening against you that runs long (many hits or a lot of damage). Look
at each hit after the first and ask, in this order:

1. **Was there an escape window?** Free frames (out of hitstun and
   hitpause) before the next hit. No window means a true combo at that
   percent: the fix is earlier, in neutral or DI. A window that wasn't used
   means the problem is what I did with it: an airdodge into his landing, a
   jump he read, holding shield too late, or nothing at all.
2. **Combo DI.** At low percent, DI away from his follow-up (usually out,
   perpendicular to the launch) to make him travel further. Holding *up*
   (survival DI) on a weak hit gives him an easy follow-up. Stick along the
   launch does nothing either way.
3. **Predictable DI.** If my combo DI always goes the same way on the same
   starter, he can wait there. Count DI direction per starter move.
4. **SDI and drift.** On multi-hits and weak hits, did I SDI out (the game's
   `SSDI` effect)? After hitstun, did I drift away or stay under him?
5. **Accidental DI.** Any stick input during hitpause counts: a fast fall,
   a dash or an attack input can put the stick somewhere bad.
6. **Fall speed and weight.** Fleet is floaty and light: she gets juggled
   longer than heavy fast-fallers. That changes which options escape; it
   isn't an excuse.

### Dropped conversions (my openings that ended early)

A short opening at a percent where more was possible. Ask why it ended:

1. **He DI'd away** and my follow-up went where he had been. Compare his
   DI to the direction of my next move or dash.
2. **Too far for my next move.** Distance at the end of his hitstun against
   the learned reach of my fast options.
3. **I whiffed** the follow-up (an attack with no hit in the window), or
   chose a move too slow for the frames I had (startup against his
   remaining hitstun). That's a decision problem when a faster move was in
   range, and an execution problem when the right move was late.
4. **He escaped**: airdodge, jump, parry or SDI out of a multi-hit.
5. **Knockback outgrew the combo**: at higher percent the same follow-up
   stops linking. Then the right choice is a kill move or a setup, not
   another string hit.
6. **I didn't follow at all**: I was free, he was in hitstun or tumble, and
   I did nothing or went back to neutral.

A short opening is only a finding when the replay shows a follow-up was on
the table. "Little damage followed" alone doesn't prove more was possible.

`replay-review --punish` measures this: for every hit, the frames between
my first free frame and the end of his hitstun, and which of my moves would
have connected in that window from where I stood (or after a dash or
drift), using startup and reach measured from the replays.

### Shield: frame advantage as played

The "on shield" number in a frame data table is the best case: the hit on
the last frame before landing. In replays it's measured per instance: the
frame the defender leaves shieldstun minus the frame the attacker can act.
In 117 of my games N-air on shield was −5 at best and −13 at the median,
because every frame still airborne after the hit adds a frame of
disadvantage (−7 when hitting 0–1 frames above the ground, −26 at 16+).
Whether that's punishable depends on the defender's fastest out-of-shield
option that reaches: everyone's grab is 7 frames, and jump + aerial is
jumpsquat (4) plus the aerial's startup. Spacing matters as much as the
number: my N-air on shield from under 60 cm was punishable 85 times in 95,
and from 180 cm or more 4 in 42.

Out of shield, a "true punish" is one that lands before the attacker can
act. Hitting them afterwards still happens when they don't move, but it
depends on their mistake: that's a late punish.

### DI mixups

Combo DI goes *out* and survival DI goes *up*. In the middle percents a hit
can be either a combo starter or a kill move, so DI becomes a guess:
- **Defending**: survival DI on a weak hit eats a follow-up; combo DI on a
  strong hit can die early off the side. Vary combo DI so his follow-up has
  to react; know the percent where each of his starters starts killing.
- **Attacking**: watch where he DIs and follow that way, or set up for his
  usual DI. A defender who always DIs out can be killed early by a strong
  horizontal move. A combo that only works against one DI is a read, not a
  confirm.
- **In a review**: for each starter move and percent band, count his DI
  directions (in, out, up, down, none) and mine. A one-sided count is
  something to exploit or fix.

### Report layout

1. **The read**: what decided the set, in behaviours, not the score.
2. **Stock by stock**: one line per lost stock: what opened it, the killing
   hit and percent, DI on it, and the one thing that would have changed it.
3. **Neutral**, **Advantage**, **Disadvantage**, **Recovery / edgeguard**:
   the numbers per phase, briefly, as evidence for the findings.
4. **Fix this first**: the costliest finding as *pattern* (count,
   timestamps) → *why it costs you* (measured cost, his options) → *do
   instead* (replacement and cue).
5. **Also worth fixing**: one or two more, same shape.
6. **Exploit next game**: what *he* repeated, with the counter.
7. **Keep doing**: one measured strength.
8. **Practice**: one drill per finding, with a target the next review can
   check ("from the ledge, drop + double jump fewer than 1 in 3").

Each finding and stock line gets a clip of the moment (`render-clips.mjs`).

### What the tool measures for this

| Question | Report section | Still missing |
|---|---|---|
| Where openings start, both sides | *Where openings started*: neutral, scramble, shield, getup, landing, ledge / offstage | whether the first hit was a whiff punish, a bait or a trade |
| Why my openings ended | *Your openings: how they ended*: whiff, escaped, too far, lag, no follow-up, hit back, with his DI on the last hit and the gap | whether the whiffed follow-up was the right move but late (execution) |
| Why his openings on me ran long | *Inside his strings*: what I did each time I could act, my drift, how often he hit me again; his longest openings hit by hit with my DI | |
| Combo DI and DI mixups | *Combo DI*: DI direction per move below 80%, both players, and how often each got followed up | percent bands finer than "below 80%" |
| Landing from juggles | *Landing*: options on the way down and whether I got hit | |
| Recovery and edgeguards | *Recovery and edgeguards*: how each recovery after a launch ended, height back at the ledge, first option, what hit it; my own trips off the stage | the exact route (high / low / wall) beyond height at the ledge |

## How the tool turns this into judgements

| Judgement | Rule | Confidence |
|---|---|---|
| Hit, move, damage | damage rises on the defender; the attacker's attack animation on that frame (or up to 8 frames back) names the move; a hitbox owned by another entity is a projectile, named by the game's attack id or the attacker's last attack | high |
| Opening | Slippi-style: ends after 45 free frames, a hit back, or a stock | high |
| Engine states | `ERivalsCharacterState` names, read from the executable (via Sandbert's Space) | high |
| Kill / death | defender enters state 9 (`Dead`); the last hit within 5 s is the killing hit, else "no hit (SD)"; blast zone from the last position | high (blast zone: medium) |
| DI input | the stick on the frame the launch turned, or one or two before, whichever the game's rotation formula explains (as Sandbert's Space) | high |
| DI effect | knockback angle on the hit frame vs the frame it changes, against the game's limit (±18°, more for spikes and repeats) | high |
| Lethal hit | the game's critical-hit effect on the hit; such deaths aren't blamed on DI | high |
| Fast fall / crouch cancel / SDI | the game's own effects attached to the fighter | high |
| Survival DI verdict | the rule above (≤ 50° up is good, ≥ 65° sideways is good) | medium: ignores stage position and blast-zone shape |
| Escapable hit | the defender had been free (out of stun) ≥ 3 frames before the next hit of a string | medium: "free" includes tumble, where only some options are fast enough |
| Missed punish | opponent stuck in landing lag / knockdown / parry stun (measured length), player free, opponent inside the learned reach of a move whose startup (+4 jumpsquat for aerials from the ground) fits, and no hit followed | low–medium: ignores reaction time, what the player was already committed to, and hitbox shape |
| Better move | a whiffed move with the opponent outside its learned reach but inside another no-slower move's | low: reach boxes are 2D percentiles, not hitboxes |
| Opening phase | from the defender's frames in the second before the first hit: hit the attacker (scramble), off the stage or on the ledge, getup/tech, shield, still airborne since the attacker's previous hit (landing), else neutral | medium: one label per opening, first match wins |
| Opening end reason | for openings the defender got out of: the attacker still in their move or landing lag 10+ frames after the defender could act (lag), a new attack that hit nothing within 40 frames (whiff), the defender's first action an escape option (escaped), no move's learned reach covering him (too far), else no follow-up | medium: a whiff can be a reasonable cover option; "too far" uses learned reach |
| Exit from stun | the first frame the defender can act after a hit; first action within 20 frames; average stick x over 10 frames relative to the attacker (drift) | high for the action, medium for drift (stick, not resulting motion) |
| Recovery | airborne beyond the stage edge (or 150 below the stage) and actionable, until ledge, stage, a hit or death; hits in the first half second with nothing tried are left to the combo sections | medium: stage edge is estimated; platforms and walls aren't modelled |
| Burn and other status damage | damage of 1% with no knockback and no hitpause isn't a hit | high |
