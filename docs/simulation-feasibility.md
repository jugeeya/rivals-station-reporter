# What it would take to simulate Rivals 2 ourselves

Investigation notes from Dec 16, 2026 (game 1.8.2). The test data was the 13 Loxodont dittos vs Zhura from Dec 15:
- 987 hits with knockback,
- ~1,000 launches traced frame by frame.

## Summary

The game is data-driven, and its launch physics are simple enough to copy exactly. A simulator for launches, kill checks and combo checks is realistic.

The hard part is **hitbox geometry**. Hitboxes are spheres attached to animated bones, so "would this move have connected" needs either the animations or a capture of hitbox positions from the running game.

A full what-if replay of a whole game stays out of reach. The opponent's later decisions can't be simulated.

## 1. What the replay records per fighter per frame

Beyond what `replay-review` already uses, the replay records:
- `CharacterData`: the character asset, e.g. `/Game/Characters/Loxodont/CD_Loxodont`;
- the collision box (`EcbData`);
- `HurtboxInfo[]`: bone name, state and offsets;
- `HitData.LastHitboxData`: damage, SDI/ASDI multipliers, drift-DI multiplier, hitfall hitstun multiplier and hitpause movement of the last hitbox that hit you;
- `KnockbackDecelerationMultiplier`;
- `HitpauseLocation` and `HitpauseJoystickAngle`;
- landing lag and IASA frames;
- `CpuData`, the CPU opponent's settings.

It does not record a move's base knockback, knockback scaling, angle or hitbox shapes. Those live in the game's assets.

## 2. Game data: where moves and physics are defined

`Rivals2/Content/Paks/Rivals2-Windows.pak`:
- 2.9 GB, pak version 12;
- **not encrypted**; entries are Oodle-compressed;
- 96,918 files.

Per character (Loxodont shown):

| Asset | Type (from your `Rivals2Structs` header dump) | What it holds |
|---|---|---|
| `Characters/Loxodont/Attacks/ATT_Lox_*` (one per move) | `FRivalsCharacterAttackData` | windows (timings, velocities, cancels, hurtbox changes, which hitboxes are active), hitbox attributes, on-hit properties, throw data |
| `CD_Loxodont` | `RivalsCharacterData` | `Weight`, `Gravity`, `HitstunGravity`, `FallSpeedMax`, `FastFallSpeed`, friction, jump, air and dodge speeds… |
| `HB_Lox` | hurtbox set | bone-attached hurtboxes |
| `Animation/AN_Lox_*` | animations | bone motion, which places hitboxes and hurtboxes |

Hitbox on-hit properties (`FRivalsHitboxOnHitProperties` and the advanced block) include:
- `Damage`, `BaseKnockback`, `KnockbackScaling`, `KnockbackAngle`;
- `HitstunMultiplier`, `HitpauseMultiplier`, `SDIMultiplier`;
- `bIgnoresWeight`, `ForceTumble`, `FinalBaseKnockback`, the angle mode, and more.

Hitbox attributes (`FRivalsHitboxAttributes`): `BoneName`, `OffsetBoneName`, `Offset`, `Radius`, interpolation and groundedness. Hitboxes are **spheres on bones**, swept between frames (`RivalsActiveHitbox` keeps the current and previous location).

The `.usmap` and header dump in `~/Documents/Games/Rivals2Structs` (from March, an older build) should be enough to parse these assets once they're decompressed.

**Blocker:** there is no Oodle decompressor on this machine, so the assets can't be read yet.

## 3. Formulas measured from the replays

**Knockback is exactly linear in the victim's percent after the hit**, per hitbox:
- Up throw: `KB = 29.46 + 0.1440 × percent`, ±0.01 over 90 hits.
- Every hitbox that could be isolated (an attack with a unique damage value) fits to ±0.01.
- The noisy groups mix sweetspots, sourspots and multi-hits that share a damage value. The move assets will separate them.

**Hitstun ≈ 1.36 × KB** (±0.5 frames) for every clean hitbox. The exact rounding and the `HitstunMultiplier` hitboxes still need to be pinned down.

**Launch flight**, every frame of hitstun:
```
|kb| -= 0.54                 (along its direction; ~0.538-0.542, scaled by KnockbackDecelerationMultiplier)
vy  = max(vy - 1.06, -21.6)  (hitstun gravity, fall cap; Loxodont)
pos += (vx, vy) + kb
```

Predicting from the first frame after hitpause gives these position errors (a character is ~180 units tall):

| Frames ahead | Launches | Median error | 90th percentile |
|---|---|---|---|
| 10 | 729 | 0.1 | 0.1 |
| 20 | 621 | 0.1 | 0.2 |
| 30 | 482 | 0.2 | 0.4 |
| 45 | 211 | 0.3 | 0.6 |

The few large misses are wall or platform collisions or a new hit with no hitpause, not model error.

## 4. What a simulator needs, in order of difficulty

1. **Launch and kill check:**
   - knockback (base and scaling per hitbox from the assets; weight from `CD_`);
   - DI rotation (the formula `replay-review` already uses);
   - flight (above);
   - blast zones per stage (from stage assets, or from the death positions in the replays).

   This is easy once the assets are readable. It's partly possible now with values learned from the replays, for hitboxes you've landed at two or more percents.
2. **Combo check:** add frame data from the attack windows (startup, active frames, ending lag, cancels) and the victim's options after hitstun (airdodge, jump, drift from `CD_`). Moderate effort.
3. **Hitbox and hurtbox geometry:** a hitbox's position needs the bone's position on that frame of the animation. There are two options:
   - Parse UE5 animation assets (ACL-compressed) and skeletons. This is a big job.
   - **Capture `RivalsActiveHitbox` world positions from memory**, with the live reader, while doing each move in training mode. This needs no animation parsing, and the live reader can already attach.
4. **Stage collision:** floors, platforms, walls and ledges from stage assets or from the replays.
5. **Whole-game what-ifs:** not feasible. After a change, the opponent's real choices no longer apply, and the game's raw per-frame inputs aren't stored in replays.

## Update: the assets are readable (Dec 16)

### How to read them

1. **Decompress.** `~/src/ooz-linux/libooz.so` is the open-source `ooz` Kraken decompressor (github.com/powzix/ooz), built as a Linux library. Only the decompression code is compiled; its Windows-only command line is left out.
2. **Extract.** `tools/sim/pakx.py <pak> <regex> <outdir>` reads the pak index and writes the matching files, decompressed.
3. **Get the schema.**
   - `ue_explore usmap <out>` writes a `.usmap` from the running game. It reads `/proc/<pid>/mem` only; nothing is injected. Since the game is a separate process, the main menu is enough.
   - The March `.usmap` in `Rivals2Structs` is out of date. For example, `RivalsCharacterAttackData` gained `OnlyWalljumpWithLedgesDisabled`.
   - The 1.8.2 schema is saved at `tools/sim/data/Rivals2-1.8.2.usmap`.
4. **Parse.** `tools/sim/uasset.py <usmap> <file.uasset>` prints the class defaults as JSON.

   Format details that differ from what's commonly documented:
   - a class's own fields come *before* its parent's;
   - bools take one byte;
   - the zero mask covers only zero-flagged fragments;
   - enums inside maps and arrays are stored as names.

All 41 Loxodont moves, `CD_Loxodont` and `HB_Lox` parse. They are saved as JSON in `tools/sim/data/loxodont/`.

Example: forward air (`ATT_Lox_Fair`).

| Part | Values |
|---|---|
| Windows | Startup 12, Active 4 (2 early + 2 late), Recovery 34 |
| Landing lag | 12 |
| Sweetspot | 9 damage, base knockback 4, scaling 0.72, angle 40 |
| Sourspot | 7 damage, base knockback 5.5, scaling 0.40, angle 45 |
| Hitboxes | spheres of radius 60–70 on `AxeHandleUpper2_M`, `AxeHandleLower3_M` and `AxeHead_M` |

`CD_Loxodont` confirms the replay measurements:
- `HitstunGravity` is 1.06 and `HitstunFallSpeedMax` is 21.6, matching the measured flight.
- `FastFallSpeed` is 28, the second fall cap seen in the replays.
- `Weight` is 110.

### Knockback and hitstun, matched to the asset values

`tools/sim/kbfit.py` matched replay hits to their hitbox by attack and damage. 629 hits could be matched to exactly one hitbox. Two formulas came out of it.

**Knockback:**
```
KB0 = 3 × (BaseKnockback + 0.12 × KnockbackScaling × percent_after_hit × w)
measured on the first frame after hitpause = KB0 − 0.54 (one frame of decay)
w = 1.0 for throws, 0.98083 for every other Loxodont hitbox (probably weight 110; one character can't pin down the weight formula)
```
- 550 of 629 hits match within 0.05.
- Most mismatches are the down tilt sweetspot and weak grounded hits (jabs, up tilt, dash attack early, nair hit 3). Grounded or non-tumble knockback seems to follow other rules, and crouch-cancel and armor are other likely causes.

**Hitstun:** `floor(1.3566 × KB0 × HitstunMultiplier)`, matching 548 of 550; both misses are off by 1 frame.

### What's left for a launch/kill/combo calculator

- **The weight formula.** Needs one replay set against another character.
- **DI.** `replay-review` already measures it.
- **Grounded and non-tumble knockback.**
- **Blast zones per stage.**
- **Frame data from the windows.** Already in the parsed JSON.

For "would it connect", hitbox positions need bone motion. The two options are still parsing the animations, or capturing `RivalsActiveHitbox` positions from memory in training mode.

## Update: the movement model (Dec 16)

`tools/sim/rivalsim/` is a Python prototype of a fighter's per-frame physics. `harness.score()` tests it *teacher-forced*: given the recorded frame t, the frame t+1 state and the frame t+1 inputs, predict frame t+1's velocity and knockback. It then counts exact matches (within 0.0025, the replay's quantization).

**On the 13 Loxodont dittos, 84.8% of all frames (171,255 of 201,995) are predicted exactly.** By area:

| Area | Exact | Rules found |
|---|---|---|
| Air drift / fall / fast fall | 100% (Lox), ≥99.7% Zet/Fle/For/Kra/Cla/Sla/Bur | accel = AirAcceleration × (0.3 + 0.7·\|x\|) while any direction action is held, capped at AirSpeedHorizontalMax·\|x\|; FrictionAir when no L/R held or above max; a fall speed already beyond the cap is kept; fast fall = DownHard pressed in the last 6 frames while vy < 0 |
| Jumps | 21,254 / 21,256 | takeoff: one more frame of ground friction, clamp to 0.75·JumpSpeedHorizontalMax, + 0.25·JSHM × last JumpSquat stick x, then air accel (no friction); vy = hop speed − gravity. Double jump: vx = DoubleJumpMaxHorizontalSpeed × x (faster momentum is kept), vy = DoubleJumpSpeed − DoubleJumpSpeedDecay × jumps done − gravity |
| Dash / run / walk | 16,647 / 16,654 dash, 3,041 / 3,049 run | ground friction doubles above \|v\| 9 (every character); dash start = DashSpeed + v after friction (floor DashSpeed/2), but from Idle/WaveLand only 20% of backward speed is lost; dash: friction + DashAcceleration × stick x, never past the line InitialDashSpeed→DashSpeed over DashFrames; run closes 20% of the gap to RunSpeedMax × x each frame |
| Shield, parry, rolls | ~all | fixed friction 0.6 (tech rolls 0.5), doubled above 9 |
| Attacks | 68,043 / 69,013 | per-window ATT_ data: MovementProperties overrides, VelocityData (Set/Mul/Const applied before physics, Add after), StateFlags CanAerialDrift / DisableGravity / PreventFastfalls |
| Hitstun / tumble | 31,219 / 31,557 | knockback shrinks 0.54/frame along its direction, the multiplier scaling only the vertical part; HitstunGravity / HitstunFallSpeedMax; tumble drifts, and caps total fall (velocity + knockback) at FallSpeedMax |

The other per-character mechanics found so far:
- Wrastor's air speeds.
- Absa's gravity jump.
- Maypul's extra fall speeds.
- Lox special moves with VelocityModifiers.

Not modelled yet:
- air dodge;
- ledge states;
- thrown/grabbed;
- respawn/death;
- landing transitions;
- stage collision (position = previous + velocity + knockback holds on 97% of frames);
- **the state machine** (which state follows given the inputs). That last one is the big remaining piece for replaying a game from inputs alone.

## Update: closed-loop simulation (Dec 16)

`tools/sim/rivalsim/sim.py` steps a fighter from its own state plus controller input
alone: state machine (`states.py`), attack choice and window progression including
window cancels (`attacks.py`), velocity (`model.py` plus transition rules), and stage
collision (`stage.py`, data for every stage parsed from the `Stage_*` assets). The ECB
bottom, which the game derives from animation bones, comes from a table learned from
replays not used for scoring (`ecb.py`).

Scored with `python3 -m rivalsim.rollout_score`: from every 37th frame of the 13 Lox
dittos, simulate H frames with the recorded inputs and compare with the replay
(windows involving hits, shields, ledges are skipped: those need the opponent).

| horizon | states identical | position within 1 | within 10 |
|---|---|---|---|
| 10 frames | 90.7% | 82.8% | 86.4% |
| 30 frames | 80.8% | 70.2% | 74.6% |
| 60 frames | 67.3% | 53.1% | 58.8% |

Rules found on the way:
- Landing: the ECB bottom (origin + EcbBottomYOffset) crosses a surface, using last
  frame's offset at the start and this frame's at the end. The offset freezes for 14
  frames after touching ground (FreezeEcbBottomTimer).
- Waveland snap: an air dodge started with the origin within 100 below / 35 above a
  surface (or 60 past its end) lands immediately, keeping the air dodge's x velocity.
  Air dodge directions snap to cardinals within 20 degrees.
- On a transition frame the old state's physics step runs; WalkTurn then keeps 20% of
  it; RunStop/RunTurn hold velocity for 3 frames; RunTurn then adds RunTurnAcceleration.
- Aerials (Groundedness AirOnly) land into LandingLag with IASA = LandingLagFrames
  (4 if landed in the first 5 frames or after IASA); specials keep going on the ground
  through their Grounded window cancel.
- Grounded attacks, rolls, jumpsquat and standing states stop at ledges; dash, run,
  waveland and landing lag slide off.
- Attack choice: right stick press wins (newest one), smash input = hard flick within 4
  frames, stick deadzone 0.2875 (matches the dragdown wiki).

## Update: hit resolution (Dec 16)

`tools/sim/rivalsim/hits.py` resolves a hit once it connects. During hitpause the
victim's KnockbackVelocity already holds the launch vector before DI, so the replays
give exact targets. 755 Lox ditto hits (pummels excluded; 110 hits whose attack window
had no hitbox with that damage are unmatched, mostly multi-part specials):

| quantity | exact |
|---|---|
| knockback (±0.02) | 96.8% |
| angle (±0.5°) | 98.4% |
| hitstun | 98.8% |
| hitpause | 97.2% |
| DI rotation (±0.3°) | 91.1% |

Rules (they match the dragdown wiki where it has them):
- `K = 3·C·(BKB + KBS·G·0.12·P·255/(W+150))`, P = percent after the hit, C = 0.8 when
  crouching, W = 100 when the hitbox ignores weight; throws use weight factor 1.
- `G` (grounded victim, downward angle) = 1 + 0.25·(1 − (|θ−270| − 30)/40)², clamped
  1–1.25, multiplying only the scaling term. Below the lowered tumble threshold
  26·(1 − 0.125·(1 − |θ−270|/90)) the victim flinches; otherwise the angle reflects up.
- `FinalBaseKnockback`: base knockback slides linearly to it across the hitbox's active
  frames (t / length).
- Hitstun = floor(K·4.07/3·HitstunMultiplier), times 1 → 0.75 for downward angles on
  airborne victims.
- Hitpause = floor(Damage·HitpauseMultiplier) clamped 3–24; throws use half.
- DI, read from the stick on the launch frame: rotation = cap·sin²(δ) toward the stick,
  δ = stick angle − launch angle; full cap when δ is within 23° of perpendicular; cap 18°
  (24° for launches 200–340°, interpolated at the edges), scaled by stick magnitude / 0.9.
  Still open: the repeated-hit bonus (+3° seen) and a few near-vertical cases.

Not done: **hit detection.** Hitboxes are spheres on bones (`HitboxAttributes`) and
hurtboxes are capsules on bones (`HurtboxInfo`, `HB_<char>` asset); neither position is
recorded in replays, so detection needs the skeleton and the ACL-compressed animations.

## Update: hit detection geometry (Dec 16)

`tools/anim/` is a small .NET exporter built on CUE4Parse (needs the .NET 10 SDK and a
CUE4Parse checkout with `CUE4Parse-Natives` built for ACL + Oodle). Rivals 2's cooked
assets need CUE4Parse's UE 5.8 profile with object version 1018 (header version -9,
saved hash, import type hierarchies, and a package name on every import):

    UE_GAME=GAME_UE5_8 UE_VER=1018 dotnet tools/anim/bin/Release/net10.0/AnimExport.dll \
        "<Rivals 2>/Rivals2/Content/Paks" tools/sim/data/Rivals2-1.8.2.usmap <out> Loxodont
    python3 -m rivalsim.geometry build Loxodont <out>

It decodes 168 of 173 Lox animations (the 5 left use an unsupported codec: teeter, a
victory pose, two skin intros). `rivalsim.geometry` keeps the 21 bones that hitboxes
and hurtboxes hang on (2.9 MB gzipped) and puts both in world space:

- Mesh is Z-up, +X forward: world = (x + facing·X, y + Z); the replay position is the feet.
- Attack windows play animation frames `AnimationStartFrame + WindowTimer ·
  AnimationLengthFrames / WindowLengthFrames` — no frame offset (±1 is clearly worse).
- Hitboxes are circles on bones (`Offset` in bone space); hurtboxes are the 11 capsules
  of the `HB_<char>` physics asset, projected to the X–Z plane.

Against all 13 Lox dittos (specials excluded):

| check | result |
|---|---|
| hit frames where a hitbox overlaps a hurtbox | 567/625 = 90.7% |
| active-hitbox frames within 150 units with no hit, where nothing overlaps | 717/773 = 92.8% |

Most disagreements are within 20 units and involve victim poses I only approximate
(jump/tumble animations played at StateTimer). Sweeping hitboxes from the previous frame
gains 9 hits but adds ~30 false overlaps, so the test is per-frame. Not modelled yet:
intangibility, hitbox Groundedness, multi-part specials and projectiles.

## Update: corrections from the executable (Dec 16)

From `docs/re-findings.md`, applied and rescored:
- Dash: the speed line runs from |InitialDashSpeed| to **RunSpeedMax** (not DashSpeed),
  clamp is symmetric, friction is skipped on the frame the dash ends. Exact on 6984/6984
  dash frames.
- Ground friction doubles above |v| 9 only in the listed states; an attack's own friction
  override always doubles.
- LandingLagDuration = 2 × IASA.
- Air dodge: strict 20° snap, angle rounded to a whole degree.
- Knockback decay zeroes each component on its own (34162 vs 34154 exact frames).

Rollouts (no state divergence / position within 1 unit): 30 frames 80.8% / 70.5%,
60 frames 67.3% / 53.6% (was 53.1%).

## Update: two fighters hitting each other (`rivalsim/match.py`)

`Match` steps two `Fighter`s together and resolves hits between them each frame:

1. Freeze both fighters through hitpause. Smash DI collects during the freeze.
2. Apply DI and the smash DI offset on the frame hitpause ends.
3. Run the attacker's active hitboxes against the victim's hurtboxes. The
   hitboxes are swept from where the same bone was on the previous animation
   frame. Both sides are 3D capsules; the hurtbox depth is squashed by 0.33 and
   the hitbox is clamped to the play plane. The test is strict, as found by RE.
   - If several hitboxes overlap, the first one listed is used.
   - Rehits are tracked per victim with `CanRehitAfterXFrames` counters.
4. Apply knockback, hitstun, hitpause and the hitstun state.
   - Flinch hitstun is doubled.
   - Landing out of Light/Medium hitstun lasts `clamp(remaining, 8, 16)`.
   - Techs use the game's `TechLockoutTimer`.

Non-attack animations follow the game's timing:
- Hitstun-type states stretch their animation over HitstunDuration.
- Fixed-length states stretch it over their state length.
- Looping states play 1:1 and wrap.

**Scores.** Each replay hit is simulated from 6 frames before it, from both
fighters' recorded inputs (667 hits in the Lox dittos):

| | Result |
|---|---|
| Same frame as the replay | 81.1% |
| Wrong frame | 56 |
| No hit | 70 |
| Launch | 96.1% |
| Hitstun state | 98.0% |
| Hitstun frames | 97.4% |
| Hitpause | 98.5% |
| Victim 10 frames later | same state 92.4%, median position error 5.4 |
| Victim 25 frames later | same state 80.6%, median position error 20.1 |

Geometry checked directly against replay frames: 96.1% of hit frames overlap,
and 94.9% of near-misses stay apart.

**Two RE corrections**

The replays first disagreed with the RE findings in two places. RE Part 3
resolved both.

- **Hitbox priority.** The hit queue keeps one hitbox per attacker: the one
  with the lowest HitboxID, which is the first listed. Max knockback only
  decides between different attackers. That matches the replays 194/206.
- **DuplicateAttackCount.**
  - It goes up by 1 only on a new swing (a new attack start, not the next jab
    or Nair hit) of the same move by the same attacker.
  - The victim must not have left hitstun since the last hit. Flinch and
    HitstunLand count as hitstun for half their duration.
  - Starting an attack resets the count.
  - The sim's count matches the replay on 539/541 hits. The DI bonus is +3°
    per count, up to 2.

With the DI bonus, the victim's median position error 25 frames after a hit
is 20.1.

Single-fighter rollouts (no hits) improved after counting a held Attack button
as charging a strong:

| Horizon | No state divergence | Position error < 1 |
|---|---|---|
| 1 frame | 97.1% | 95.9% |
| 60 frames | 67.8% | 53.9% |

## Update: air dodge, tumble, smash DI

**Air dodge** now follows the windows seen in the replays and the RE notes:

| Window | Frames | Movement |
|---|---|---|
| 0 | 2 | full speed |
| 1 | 16 | slows by AirDodgeFriction along the vector |
| 2 | 10 | stopped |
| 3 | from frame 28 | gravity returns |

- The floor check runs every frame at the new position, not only on frame 0.
  It catches a floor up to 100 above, so a dodge carried past a stage edge
  from below snaps up onto it the frame it crosses.
- Landing in window 0 or 1 is a WaveLand; later it is a Land.
- One-step accuracy inside air dodge went from 1252 to 1877 exact frames. The
  remaining errors are mostly walls, which aren't modelled.

**Tumble**
- A shield press that starts the tech timer is used up by the tech.
- The air dodge out of tumble comes when shield is *released*. This matched
  10/10 cases, with no false dodges.

**Smash DI** snaps the stick to the nearest of 8 directions, so a diagonal
moves 21.2 per axis. It applies at any hitpause length.
- This is what makes grounded victims hit with weak upward knockback land at
  once when they hold down-forward.
- The exact push rule is still a fit. Pushes are counted from neutral only;
  counting direction changes made things worse.
- The replays also show a 45-unit straight-down exit and some vertical
  residuals that don't fit the rule. These are flagged for RE.

**Scores now**

| | Result |
|---|---|
| Hits on the same frame | 82.6% |
| Victim 10 frames later | median position error 0.7 (was 5.4), exact 50.8% |
| Victim 25 frames later | median position error 15.8 (was 20.1) |
| 60-frame rollouts | 68.9% no state divergence, 55.7% within 1 unit |

## Update: ECB from bones, attack residuals

**ECB bottom from bones.**
- The geometry data now carries the 9 `EcbBones`, and `ecb.from_bones`
  applies the RE rule: lowest bone, damped above half the ECB height, capped
  at MaxEcbBottomYOffset.
- It is exact in tumble and in most aerials (Nair, Uair, Fspecial,
  Nspecial), and close in hitstun.
- It is about 2 units low in Fall, AirDodge and Bair, probably animation
  blending.
- Backward double jump uses an animation we don't have; its ECB is about 25
  units above `AN_Lox_DJump`.
- So the sim uses bones for hitstun and tumble, and the learned median
  elsewhere.
- During hitpause the victim's ECB now follows its hitstun pose, as in the
  replays.

**What's left in attacks.** Attack frames are 97.7% exact one step ahead. Most
of the rest is:
- **Push-apart between grounded fighters**: 1.5 or 3.0 per frame within
  about 115 units. The rule is unknown; it's queued for RE.
- **Walls**: wall techs and wall jumps.
- Throws.

## Update: RE Part 4 (smash DI, heavy landings, push-apart, walls)

**Smash DI** (UpdateHitpause, RE S1). Both pushes happen only on the
hitpause exit frame:
- **SDI:** 60 × SDIMultiplier along the raw stick. It only fires if the
  stick is "armed": the angle stored at the hit is cleared once the stick
  returns to the deadzone or moves 45°.
- **ASDI:** 30 × ASDIMultiplier along the stick snapped to 8 directions.
- Ftilt's sour hitbox has ASDI 1.5, which explains the 45-unit exits.
- Result: the victim's median position error 10 frames after a hit fell to
  0.0 (58.6% exact). 25 frames after, it fell from 16.5 to 6.4.
- Still open: for a victim hit on the ground, a straight-down push sometimes
  lands them and sometimes moves them not at all (the ground raycast). A
  knockback-size rule for this made things worse.

**Landing out of heavy hitstun** (slot 0xd90, RE S2). KnockdownEnabled is on
in these matches. So:
- Light/Medium hitstun landings can't tech.
- Heavy and Down hitstun bounce only when the vertical knockback is below −40
  with more than 30 frames left; otherwise the result is a tech or
  KnockdownStart.
- The bounce speed (about 0.8 × the fall speed) is fitted from a single
  replay case.

**Push-apart** (ResolvePushboxes, RE S6).
- Grounded fighters within half the sum of their ECB widths (120 for Lox),
  and within 50 vertically, each get 1.5 apart, clamped to ±3.
- A fighter already moving away at 5 or more per frame isn't pushed.
- Fighters are processed in slot order. The second fighter checks against the
  first one's new position, so it usually gets 3.0.
- This reproduces 99% of grounded replay frame pairs.

**Walls** (ResolveECBLeft/Right, RE S4).
- Solid platform polygons supply vertical wall edges.
- If an ECB side point (half the ECB width out, at the RE side height) is
  inside a wall, the origin is moved so that side sits 0.1 outside the face.
- Velocity is kept.
- Air-dodge one-step errors against walls are gone (2024 exact frames).

**Scores now**

| | Result |
|---|---|
| Hits on the same frame | 83.2% |
| Launch | 96.4% |
| Victim same state 10 / 25 frames later | 93.2% / 82.0% |
| Victim median position error 10 / 25 frames later | 0.0 / 6.4 |
| 1-frame rollouts within 1 unit | 97.0% |
| 60-frame rollouts | 68.9% no state divergence, 57.1% within 1 unit |

## Update: Parry Nair, intangibility windows

**Parry in the air is a Nair.**
- A fresh Parry press while actionable in the air starts a Nair, in 63 of 64
  replay cases. This includes acting out of hitstun.
- The attack chooser already knew this, but the air action check never took
  Parry as an attack input.
- A Parry press is no longer used up by the tumble tech input.

**Intangibility windows** replace "always intangible" for dodge-type states.
These are measured from replay hits against hitbox overlaps that didn't hit
(StateTimer on the hit frame):

| State | Intangible frames |
|---|---|
| AirDodge | 2–17 (its slowdown window) |
| SpotDodge | 1–18 |
| Rolls | 2–18 |
| Techs | 1–19 |
| Getup rolls | 1–20 |
| LedgeRoll | 1–29 |
| Parry | 5–12 |

- LedgeHang is hittable; LedgeGrab stays intangible.
- The game keeps these in the state animation data, which RE couldn't reach.

**Scores now**

| | Result |
|---|---|
| Hits on the same frame | 88.5% (was 83.2%) |
| No hit | 36 (was 57) |
| Launch | 96.3% |
| Victim 10 frames later | same state 92.7%, median position error 0.0 |
| 60-frame rollouts | 69.2% no state divergence |

The misses left are split between drift before the hit (49) and the hit test
(28).

## Update: per-player control settings

Replays record inputs as game actions (Attack, Parry, Grab, RSLeft…). The
player's control settings, saved per tag as ControlSettings in
`Rivals2_PlayerTagSaveSlot.sav`, decide what those actions do. Replays don't
carry these settings: the replay schema has no control-settings field, only
ruleset ones (DriftDiSetting, FloorhugSetting, TiltCancelSetting,
WhifflagSetting).

`rivalsim/controls.py` adds a `Controls` object per fighter, using the save's
own field names:

| Setting | Values | Default |
|---|---|---|
| right_stick | Attack / Strong / Special / Adaptive / Reverse | Strong |
| air_grab, air_parry | Nair / Nspecial / Airdodge / None | Airdodge, Nspecial |
| tap_jump | on/off | off |
| tap_strong | on/off | off |
| auto_shorthop_aerial | on/off | off |
| disable_airdodge_in_tumble | on/off | off |
| only_dash_attack_forward | on/off | on |
| roll | Default / LeftStickOnly / RightStickOnly / DoubleShieldLock | Default |
| airdodge_rounding | angle | 20 |

Some of these are not used by the sim yet: tap_jump, auto_shorthop_aerial,
disable_airdodge_in_tumble, roll and airdodge_rounding.

Where the settings come from:
- `data/controls.json` holds a player's tag settings when they're known
  (jugeeya's JUGZ! tag).
- Otherwise the settings are inferred from what that player's presses did,
  pooled across all their replays. For example, Zhura: tap strong on, right
  stick Attack, no air Parry or Grab evidence.

The game's defaults differ from dragdown in one place: Air Grab defaults to
Airdodge, not Nair.

What the sim now uses:
- Air Grab and Air Parry are forced neutral moves.
- Right-stick mode applies on the ground and in the air.
- Tap strong is per player. Before this, every fighter had tap strong.
- A Grab press that drops from the ledge is used up. It was firing as a
  buffered Nspecial during jugeeya's ledge dashes.

Scores are unchanged, because the old hardcoded behaviour happened to match
these two players: state machine 200,287 of 201,995 frames (was 200,285),
match hits 88.5%. The change matters for other players and for scripted
fighters, which now get the game defaults unless they're given settings.

## Update: shield hits, platform drops, shield options

**Shield hits** (`Match._apply_shield`). The shielding states are ShieldStart,
Shield and ShieldStun; ShieldRelease takes normal hits. Each rule below was
checked against the 122 replay shield hits.

| Rule | Formula | Source |
|---|---|---|
| Shield damage | ShieldDamageMultiplier · (0.045·D + 0.68) · D | RE H5 |
| Shield stun | max(ExtraShieldStun + max(floor(0.8·D), 1) + 1, 2), stored in ShieldStunDuration | RE H5 |
| Hitpause | clamp(floor(D · HitpauseMultiplier · ShieldHitpauseMultiplier · 1.2), 3, 24) | RE P6, matches the replay fit |
| Defender pushback | KnockbackVelocity.x = (D+4) · ShieldPushbackMultiplier, away from the attacker; Velocity.x halved | RE H5 |
| Attacker pushback | grounded attacker gets −(0.75·D + 1); an attacker moving toward the defender has Velocity.x scaled by (1 − 0.5·mult) | RE H5 |
| Shield SDI | on hitpause exit, 20 along the stick's x sign, 40 with a buffered hard tap; horizontal only | RE P5, confirmed by replays |
| Shield HP | −5/24 per frame shielding, −5/48 in stun, +1/30 otherwise, max 50; frozen in hitpause | RE H5; 99.97% of frames |

Two details the RE didn't spell out:
- **Shield HP timing:** the update reads the state from before this frame's
  actions, so a jump or attack out of shield still drains, but entering
  ShieldRelease regenerates.
- **Perfect shield:** ShieldStart with StateTimer ≤ 2 before the hit, entered
  from a buffered fresh shield press rather than a held one. This splits all 37
  replay cases. Perfect shields take no damage and set PerfectShieldTimer = 5.

**Knockback friction:** ground knockback decay now doubles FrictionGround in
Shield, ShieldStart and ShieldStun as well as Attack/Knockdown. It is decided
by the state before the transition, and matches 4,179 of 4,189 frames.

**Shield shape (RE Part 5):**
- The shield adds a sphere straight above the origin, at ShieldOffsetOverride
  (100 for Lox). Its radius is 0.63636 × ECB height × ShieldSizeMultiplier,
  about 127 for Lox.
- The body hurtboxes still count: anything touching a shielding fighter is a
  shield hit.
- A second capsule only matters for command grabs, which the sim doesn't
  model.

**Shield SDI (RE Part 5):** on the frame ShieldStun's hitpause ends, the
defender gets a horizontal push by the stick: 20, or 40 if a left/right press
was buffered in the last 6 frames. Hard taps fit the replays best (the RE
inferred which inputs count). The push is not scaled by SDIMultiplier. The
sim's exit code used to run only for launched victims, so shield SDI never
fired until this fix.

**Shield hitpause** is clamped to 3–24, and a hitbox with BaseKnockback 0
gives none (RE P6).

**Platform drops** were missing entirely: a fighter could only leave the
ground at an edge. Now:
- A fresh Down press while shielding on a platform drops through at once,
  entering PlatDrop at StateTimer 3 with air physics that frame.
- A fresh down tap from a free grounded state (Idle, Walk, Crouch, Land,
  WaveLand…, but not Dash or Run), or a buffered one on the first free frame
  after a busy state, starts PlatDrop. It stays grounded for 3 frames, then
  falls.
- The drop rule matches 52 of 78 replay drops, with 42 false drops. Most of
  the misses are drops during landing lag and right after shield stun.

**Shield options per controls:**
- The right stick dodges out of shield: down = spot dodge, sideways = roll,
  up = jump.
- The Roll setting decides which stick can dodge. jugeeya's RightStickOnly
  means left-stick taps never roll; replays confirm 0 of 52.

**Scores**

| | Before | Now |
|---|---|---|
| State machine (of 201,995 frames) | 200,287 | 200,323 |
| Hits on the same frame | 88.5% | 88.9% |
| Victim median position error 25 frames after a hit | 6.4 | 4.1 |
| 60-frame rollouts, no state divergence | 69.1% | 68.9% |
| Shield hits blocked on the same frame | — | 84.4% |
| Shield hitpause / stun / perfect / shield HP | — | 97 / 95 / 99 / 94% |
| Defender median position error 10 / 20 frames after a block | 8.4 / 29.6 | 0.0 / 0.0 (81% / 56% within 1) |

## Moving platforms, attack hurtbox states

**Moving platforms.** Six of the 14 shield hits the sim never blocked had the
defender standing on a side platform that the stage data put somewhere else.
Julesvale's and Tempest Peak's side platforms move: each platform in
`stages.json` has `Windows`, a looping schedule of
{length, velocity, active, next window}.
- `stage.Stage.set_record(r)` moves those floors to where they are on replay
  record r. The replays confirm the timing: record 0 is window 0, timer 1, and
  the platform's `Window`/`WindowTimer` fields match.
- Fighters standing on a moving platform ride along at its velocity (replays:
  idle fighters on Julesvale's side platform move ±2.2 per frame).
- Fighters now carry `_record` forward, including through hitpause, so the
  stage knows the frame.
- Still unexplained: about 110 grounded Julesvale frames stand at y=90, a
  surface the stage data doesn't have.

**Attack hurtbox states.** Attack windows can change hurtbox states through
`HurtboxStateChanges` (RE H1: "each hurtbox carries its own state").
- A change to "None" applies to the whole body. The sim treats Intangible or
  inactive as unhittable.
- For Lox this covers GetupAttack, LedgeAttack, GetupSpecial and LedgeSpecial
  startup, the Dtilt elbow and the Uspecial elbows.
- Fitted from replays: LedgeStand is intangible through StateTimer 29. There
  were 6 overlaps without a hit at timers 18–29, and hits at 30 and 35.

| Score | Before | After |
|---|---|---|
| Hits on the same frame (667) | 88.9% | 90.7% |
| Victim position error median, 25 frames after a hit | 4.1 | 3.2 |
| Shield hits blocked on the same frame (122) | 84.4% | 89.3% |
| Shield hitpause / stun / shield HP | 97 / 95 / 94% | 98 / 96 / 95% |
| Rollouts, h=60 with no state divergence | 68.9% | 71.2% |
| Rollouts, h=30 with no state divergence | 81.6% | 84.0% |

**What's left in the hit misses (62):**
- 24 hits land early. Five are the other fighter's attack connecting first in
  the sim. Several are one frame early with overlaps under 1 unit, probably
  hit-test precision. A few have deep overlaps on victims in HitstunBounceLight
  or HitstunLight that the game didn't hit.
- 14 hits never land, and 10 land late, with no drift beforehand (the hit test
  itself).
- 14 cases where a fighter had already drifted before the hit.

## Intangibility frames, exact intangible windows, aerial ECB fallbacks

**The replays record intangibility directly.** Each fighter frame has
`IntangibilityFrames`, `GlobalHurtboxState` (2 = Intangible, 5 = Shielding,
6/7 = Parrying, 12 = default) and per-hurtbox `HurtboxInfo` states.
- **IntangibilityFrames** (new in the sim, `sim._intangibility_frames`):
  - Set to 29 when a fighter leaves LedgeGrab into LedgeHang, Fall, a double
    jump, LedgeJumpStart, an attack, LedgeStand, LedgeRoll or LedgeSlip.
  - Set to 13 for a wall jump out of hitstun, and 14 for TechWall.
  - Counts down 1 per frame, frozen during hitpause.
  - Cleared when a WaveLand, or a LedgeJumpStart other than into LedgeJump,
    turns into another state.
  - Teacher-forced on every replay frame outside hitpause, this matches
    201,969 of 201,995.
  - While it's above 0 the fighter is intangible (RE H2). Five early hits
    were the other fighter's attack connecting first in the sim; in each, the
    real target still had ledge intangibility.
- **INTANGIBLE_WINDOWS** now come from where `GlobalHurtboxState` is 2 in the
  replays, not from fitting hits against overlaps. Parry stays fitted.
  - Several windows moved by one frame: SpotDodge 1–17, rolls 3–18, techs and
  getup rolls 0–19.
  - New windows: GetupNeutral 0–21, LedgeStand/LedgeRoll 0–29,
  LedgeJumpStart 0–13, GrabbedEscape 0–29, TechWall.

**Aerial ECB.** The ECB bottom for attacks comes from a per-frame median
table, which needs 3 replay samples per (attack, window, frame).
- Long aerial holds (Bair or Nair falling below the stage) ran past the
  table. The coarse fallback (about 28 instead of about 50) put the ECB bottom
  through the floor a frame early, so the sim landed while the replay kept
  falling.
- Now a missing key extends the window's last two known frames linearly.
- Nair, Nspecial, Fspecial, PlatDrop, WallBounce and LedgeSlip use the bone
  rule (RE Q1), which matched the replays better than the table for them.
- Airborne ECB within 0.5 of the replay: Bair 97%, Nair 91%, Fair 98%,
  Dair 99%.

| Score | Before | After |
|---|---|---|
| Hits on the same frame (667) | 90.7% | 91.5% |
| Shield hits blocked on the same frame (122) | 89.3% | 90.2% |
| Rollouts, h=30 with no state divergence | 84.0% | 85.2% |
| Rollouts, h=60 with no state divergence | 71.2% | 72.3% |
| Rollouts, h=60 position within 1 | 58.4% | 59.5% |

**Biggest rollout divergences left:**
- Special moves' scripted movement: Uspecial, Nspecial and Dspecial
  velocities.
- Buffered actions out of attacks: JumpSquat or SpotDodge right after an
  attack ends.
- Dash→WalkTurn.

## Single-fighter replay starts and buffered presses (Dec 16)

The starting snapshot can be just after an action used a buffered press.
`sim.rollout` replayed the input edges leading up to it, so the same press
could trigger again. Now it also calls `Ctx.consume` on recorded state
changes and timer resets, using the existing `statescore` convention.
Only records through the start are used. For starts in the first seven
records, the two slices used to pair a frame with itself. Now they always
pair adjacent records. The rollout benchmark starts at index 10 or later.

**Evidence:** replay comparison on the 11 files selected by
`harness.lox_dittos()` at 9265db7. No new thresholds or fits.
At five frames, 35 starts gained full state agreement and none lost it.
In 16 of those, the first difference was a spurious DoubleJump instead
of ShortHop (9) or FullHop (7).

| Score | Before | After |
|---|---|---|
| Rollouts within 1, h=1 (1,297 starts) | 98.1% | 98.9% |
| No state divergence, h=5 / 10 / 30 | 95.1 / 93.5 / 85.2% | 97.8 / 96.1 / 87.7% |
| No state divergence, h=60 | 72.3% | 74.3% |
| Within 1, h=60 | 59.5% | 61.2% |
| Same-frame hits (667) / launch | 91.5 / 96.6% | 91.5 / 96.6% |
| Victim same state +10 / +25, median error +25 | 93.0 / 82.5%, 3.2 | 93.0 / 82.5%, 3.2 |
| Same-frame blocks (122) / hitpause / stun | 90.2 / 98.2 / 95.5% | 90.2 / 98.2 / 95.5% |
| Defender median error +10 / +20 (within 1) | 0.0 / 0.0 (78 / 55%) | 0.0 / 0.0 (78 / 55%) |
| State machine (201,995 frames) | 200,323 | 200,323 |

**Trials left out.** Applying the same change to two-fighter starts
improved same-frame hits from 610 to 611 and median victim error at +25
from 3.2 to 2.9. Launch agreement fell from 96.6 to 96.4% and hitpause
from 98.9 to 98.7%. Shield and state scores stayed the same. Also restoring
four frames of hard-stick history gave the same headline scores as that
trial. Two-fighter starts still use the previous logic.

## Replay start audit and two interacting errors (Dec 16)

At 9265db7 with the single-fighter buffer change above, all 22 fighter
tracks have continuous record numbers and six entries in both input rings.
Checking both stick axes supported the existing 127 grid for the analog
player in all 11 files. The other player had no samples between 0.05 and
0.99 in magnitude on either axis. An instrumented run found the expected
attacker in all 610 same-frame hits and 110 same-frame blocks.

**Starting from the recorded presses.** RE Q5 documents the six slots,
their order and the jump aliases. Replacing the reconstructed buffer with
the recorded one changed the first contact through frame +6 in just two
of the 667 hit tests. Both involve an already-used jump. File numbers here
are zero-based indices into `harness.lox_dittos()`.

- File 0, start 1442. Jump was held from 1440 and absent from the remaining
  presses. Reusing it predicts DoubleJump at 1445 and Nair at 1447. Clearing
  it reproduces FullHop and the hit at 1448 with the right launch.
- File 5, start 4780. Clearing the jump correctly keeps ShortHopBackward at
  4785. Position at 4786 improves from about 29 units off to under 0.02.
  With the corrected position the analyzer picks Jab 1 Mid (3 hitpause)
  instead of Jab 1 Head (5). The replay has 5 and launch (1.57, 17.93).
  The spurious DoubleJumpBackward had hidden this error. The remaining
  question is why the contact selection disagrees at the recorded position.

| Trial | Before | Trial result |
|---|---|---|
| Recorded buffer, same-frame hits / launch / hitpause | 610 / 96.6% / 98.9% | 611 / 96.4% / 98.7% |
| Recorded buffer, h=1 within 1 | 98.9% | 98.8% |
| Recorded buffer, h=60 no divergence / within 1 | 74.3 / 61.2% | 74.0 / 61.0% |
| Keep only presses present in both buffers, h=60 | 74.3 / 61.2% | 74.0 / 61.0% |
| Previous record's buffer for each one-frame state prediction | 200,323 | 200,128 |
| Clear only spent jumps at two-fighter starts, same-frame hits / launch / hitpause | 610 / 96.6% / 98.9% | 611 / 96.4% / 98.7% |
| Same jump trial, median victim error +25 | 3.2 | 2.9 |

Restricting the jump trial to JumpSquat starts gave the same scores.
Seeding prior contacts from `EntitiesHitDuringWindow` (RE H2) and the
entity index from the dump key left hit scores unchanged. One shield miss
moved from two frames early to three late. All two-fighter trials kept
110/122 blocks and 98.2% hitpause / 95.5% stun. No trial was retained.

## Spent jump presses and backward-hop contact estimates (Dec 16)

**Jab 1, file 5 record 4786.** Re-ran REA 7.1.0 with Ghidra on a
private copy of the existing project. The two results matched the earlier
analysis byte for byte. The same-owner queue prefers the lower hitbox ID
(RE Part 3 A, 0x14672c990). The hurtbox builder scales depth by 0.33
(RE H1, 0x14685db50). Neither finding justifies changing priority.

The replay names `AN_Lox_Jump_Backward` in `FrameStartAnimation`.
The geometry data lacks that sequence and used the forward jump. At timer
2 the median facing-relative AverageBoneOffset is (-17.81, 150.64) for
backward hops versus (0.03, 130.23) for forward hops. These are different
poses. The forward pose puts the right elbow 13.18 units inside Jab 1 Mid.

- `geometry.hurtboxes` mirrors the forward jump capsules for Loxodont's
  backward short and full hops when the backward animation is missing.
  This is a replay-based approximation, **not an exact pose from REA**.
  It leaves facing, movement and double jumps alone. A real backward
  sequence takes precedence if present.
- At the recorded position the gap to Mid becomes +15.23 and Head still
  overlaps by 79.38. Jab 1 Head gives 5 hitpause and launch (1.57, 17.93).
  Only one recorded hit in this set had a backward hop immediately before
  contact and usable hitboxes. More examples are needed.
- `match.from_replay` checks each reconstructed jump press against the
  corresponding slot of the starting frame's six-slot ring (RE Q5).
  It drops spent jump presses without clearing other inputs or looking at
  later records. File 0 now stays in FullHop through 1447 and takes Nair
  at 1448. File 5 stays in ShortHopBackward through 4785.

| Score | Before | Jump only | Mirror only | Both |
|---|---|---|---|---|
| Same-frame hits (667) | 610 | 611 | 610 | 611 |
| Launch / hitpause | 96.6 / 98.9% | 96.4 / 98.7% | 96.6 / 98.9% | 96.6 / 98.9% |
| Victim same state +10 / +25 | 93.0 / 82.5% | 93.0 / 82.5% | 93.0 / 82.5% | 93.0 / 82.5% |
| Victim median error +25 | 3.2 | 2.9 | 3.2 | 2.9 |
| Victim within 1 at +10 / +25 | 59.2 / 45.9% | 59.6 / 46.2% | 59.2 / 45.9% | 59.6 / 46.2% |

Shield scores stayed at 110/122 same-frame, 98.2% hitpause, 95.5% stun,
median defender error 0.0 / 0.0 at +10 / +20 (78 / 55% within 1).
Single-fighter rollouts before and after were 98.9% within 1 at h=1,
74.3% without state divergence and 61.2% within 1 at h=60. The state
machine stayed at 200,323 / 201,995.

**Separate geometry check.** Hit overlaps stayed 760/791. Near misses
apart went from 872/919 to 871/918 (both 94.9%, 47 false overlaps).
All six backward-hop near misses in the union of the two samples remained
apart. File 8 record 11667 moved from 138.43 to 158.31 units away, beyond
the scorer's 150-unit cutoff. Short histories and ring wraparound were
also checked with a spent FullHop, a pending ShortHop and a Special press.
