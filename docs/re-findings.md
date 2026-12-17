# Rivals 2 gameplay rules, from static analysis of the executable

How to read this: each section gives the rule as the game computes it, the
function address (image base 0x140000000, file SHA-256 `70000e5b…`), a short
excerpt of Ghidra pseudocode, and a verdict against `tools/sim/rivalsim`:

- **AGREES**: the model matches the game.
- **DIFFERS**: the game does something else; the constant or rule is given.
- **NEW**: the model has nothing for this yet.
- **(uncertain)**: inferred, not fully traced.

Offsets are on `ARivalsCharacterEntity` unless marked `CD+` (the character
data asset, from vtable slot 0x9b0). Every rollback value sits inside a
wrapper. An int wrapper keeps its value at +0x1c and a float wrapper keeps it
at +0x38. So `State` is the byte at 0x2e1c and `StateTimer` is the int at
0x2f44.

## Method

- Analysis was static only. I worked on a copy of the shipped exe in the
  session scratchpad. Nothing was run, attached to or modified.
- Tools: REA 7.1.0 (`npx rea-agents@7.1.0`), Ghidra 12.2 and Temurin JDK 25,
  all from their official releases and installed under `~/tools` and `~/src`.
- **Binary size.** The exe is 228 MB. REA together with Ghidra auto-analysis
  can't finish in reasonable time: a 40 GB-heap run was still going after more
  than 20 minutes, and I stopped it. What worked:
  1. Import into Ghidra headless with `-noanalysis`, which takes about 60 s.
  2. The PE `.pdata` table already gives about 395k function boundaries.
  3. Point REA at that project with `REA_GHIDRA_PROJECT_PATH` and
     `REA_GHIDRA_PROGRAM_NAME`.
  4. `rea decompile … --provider ghidra` then takes 25–60 s per function.

  The wrapper is `tools/re/rea_decomp.sh`. A few large functions fail in this
  mode with "Bad instruction count", for example SetState 0x146736d60; I read
  those with capstone (`tools/re/dis.py`).
- **Finding functions by name.** Gameplay code is mostly not UFUNCTIONs.
  Names came from three places:
  - sol2 Lua bindings: name → thunk → vtable slot (`tools/re/sol_bindings.py`).
  - The MSVC RTTI vtable of `ARivalsCharacterEntity`, primary table at
    0x14b40f2b8 (`tools/re/rtti_vtable.py`).
  - UE property param tables, which map property names to offsets
    (`tools/re/ue_props.py`).

  From those offsets, `disp_xrefs.py` and `rip_xrefs.py` find the code that
  reads or writes each field.
- **Reading the pseudocode.** Ghidra folds UE's `FloorToInt(x)`, written as
  `ROUND(2x-0.5)>>1`, into doubled constants. For example 2.7133334 is
  2 × 4.07/3.
- Decompiled sources are kept in the scratchpad (`…/scratchpad/dc/*.c`). They
  are not in the repo.

---

## Q1. ECB bottom in the air, the post-landing freeze, and the landing test

### UpdateECB, 0x146741d30 (vtable slot 0xeb8)

The ECB is **bone-based every frame, with no smoothing**.

1. `lo` = the minimum, over `CD.EcbBones`, of (bone world Z − actor Z). It
   starts at FLT_MAX.
2. `hi` = the maximum of the same values. It starts at 10.
3. `H = CD.ECBDimensions.Y` (CD+0x468) and `half = 0.5·H`.
4. **Locked case.** The ECB is locked if any of these is true:
   - the character is grounded and `ShouldLockEcbBottomWhileGrounded()`
     (vt 0xe58) is true. The base version returns true.
   - `FreezeEcbBottomTimer > 0`.
   - the state is Attack and the attack is Intro; then `hi = H`.

   When locked, `lo = 0` and `cap = 70`. Otherwise `cap = half`.
5. **Damping.** If `lo > half`, then `lo -= (lo − half)·0.5`.
6. `lo = min(lo, MaxEcbBottomYOffset)` (value at 0x1648).
7. `top = max(lo + 25, hi)`.
   - `EcbBottomYOffset = max(lo, 0)`
   - `EcbTopYOffset = top`
8. Side points:
   - `m = max(bottom + 1, top − 10)`
   - `m = min(m, cap)`
   - `m = max(m, min(lo + 10, top − 1))`
   - `EcbLeftOffset = (−W/2, m)` and `EcbWidth = W` (CD+0x460)

```c
if (((IsGrounded && ShouldLockEcbBottomWhileGrounded) || 0 < FreezeEcbBottomTimer) || bIntro) {
    lo = 0.0;  cap = 70.0;
} else cap = half;
if (half < lo) lo = lo + (lo - half) * -0.5;
if (lo <= MaxEcbBottomYOffset) b = lo; else b = MaxEcbBottomYOffset;
top = b + 25.0;  if (b + 25.0 <= hi) top = hi;
SetFloat(EcbBottomYOffset, max(b, 0));  SetFloat(EcbTopYOffset, top);
```

Verdict:
- **DIFFERS / NEW.** The model learns a per-state, per-timer median
  (`ecb.py`). The game computes the ECB from the listed bones: Head_M,
  Chest_M, Root_M, both elbows and both knees, plus any extra bones a
  character defines. With bone positions from animation this rule is exact.
- Without bone positions, the median is a reasonable stand-in. These parts
  could still be added:
  - the damping above `half`
  - the cap at `MaxEcbBottomYOffset`
  - the minimum gap of 25 between bottom and top
- The default of `MaxEcbBottomYOffset` was not found. It is Lua-settable and
  is probably large unless a script sets it **(uncertain)**.

### The freeze timer (FreezeEcbBottomTimer, value at 0x1574)

- **Countdown.** The timer drops by 1 each frame while it is above 0, in the
  timer tick at 0x14673b000.
- **Landing sets 15.** In 0x146748240, the per-frame post-movement step, the
  grounded branch calls `CheckLanding` (vt 0xbc0). Then, when
  `ShouldLockEcbBottomWhileGrounded()` is true, it sets the timer to 15:

  ```c
  (**(code **)(*param_1 + 0xbc0))(param_1);          // CheckLanding
  ...
  cVar4 = (**(code **)(*param_1 + 0xe58))(param_1);   // ShouldLockEcbBottomWhileGrounded
  if (cVar4 != '\0') FUN_146502340(param_1 + 0x2ab /*0x1558*/, 0xf, 0);
  ```

  The other branch sets 15 when the movement component's vt 0x188 query is
  true. That may be "just left the ground" **(uncertain)**.
- **Verdict: AGREES**, explained. The value 15 counts down to 14 by the time
  the replay samples it, which matches the model's `ECB_FREEZE=14`.
- **Other writers.** These set the timer to 0, 3, 60, 15, 2, 10, 12, 30, 20,
  25 or 24 for specific states. For example:
  - AirDodge entry sets **0** (0x146723e30, `param_1+0x2ab ← 0`), so an air
    dodge unfreezes the ECB at once.
  - One state entry sets 3.

  The full list is in `scratchpad/a8.txt`; the per-state mapping is
  **(uncertain)**.

### Landing test

- **ResolveECBBottom, 0x1466f8ce0.**
  1. Sweeps the ECB bottom point from last frame's position to this frame's.
  2. On a hit or initial overlap, re-sweeps vertically from
     `(cur.x, cur.y + EcbRadius)` down to the bottom. EcbRadius is at
     movement component +0x404.
- **EcbBottomCollision, 0x146717ce0.** It snaps when
  `vel.y < 3·gravity` or `dot(relative motion, normal) < 0`. Then:
  - `pos.y = hit.y + 0.01 − EcbBottomYOffset`. When the bottom is locked this
    is simply `hit.y + 0.01`.
  - `Velocity.y = 0`
  - `KnockbackVelocity.y = min(kb.y, 0)`, except during hitstun.
- **Per-frame ground trace, 0x1467305a0.** When moving down, the start point
  is the ECB bottom, or the origin during AirDodge. The trace runs from
  `start + 100` down to `start`.
- **CheckLanding, 0x146713220 (vt 0xbc0), decides the state:**
  - AirDodge with `Window < 2` becomes **WaveLand**. If `StateTimer ≤ 4` it
    also sets flag 0x2e80 = 1, likely a "perfect waveland" marker.
  - Hitstun states 31 and 32 go to a knockdown or HitstunLand path. The lag
    is the remaining hitstun clamped to [8, 16], doubled in some cases
    **(uncertain)**.
  - An attack in the air becomes **LandingLag** (0x33). Otherwise the result
    is **Land**.

  Model: **AGREES** in structure.

---

## Q2. Waveland snap and air-dodge direction

### Direction: FUN_146720dd0 (called from AirDodge entry)

1. Take the stick angle in degrees and round it to 0.01°:
   `round(atan2·57.2958·100)·0.01`, normalised into [0, 360).
2. Get `R = GetAirdodgeCardinalRoundingAngle()` (0x14671a1d0). It returns
   20.0 by default and is a ruleset field.
3. Snap to 0, 90, 180 or 270 only when **strictly** within R of it. For
   example, `angle < R` gives 0, and exactly R does not snap.
4. Round the result to a **whole degree**, half away from zero (`modff`, then
   ±1 at |frac| ≥ 0.5).

```c
if ((R <= a) && (a <= 360.0 - R)) {
  if ((R + 90.0 <= a) || (r = 90.0, a <= 90.0 - R)) { ... r = a; if (a < R + 270 && 270 - R < a) r = 270; }
} else r = 0;
frac = modff(r, &i);  if (0.5 <= frac) i += 1.0;  return i;
```

Verdict: **DIFFERS**. The model snaps inclusively at 20° and doesn't round to
whole degrees. The game snaps strictly inside R and then rounds to an integer
degree, which matches the `AirDodgeAngle` wrapper's precision of 1.0.

### Velocity

- **Entry**, 0x146723e30 case 1:
  - StateFlags gets `|= SnapToPlatforms (0x8000000) | DisableGravity (0x2000)`
    and `&= ~CanGrabLedge`.
  - `Velocity = AirDodgeSpeed·(cos, sin)(angle)`, using exact values at the
    cardinal directions.
  - `KnockbackVelocity.y = 0`.
  - `FreezeEcbBottomTimer = 0`.
- **Update**, 0x1467459d0 case 1:
  - **Late direction.** While `StateTimer < 7`, velocity is about 0 and the
    stick isn't neutral, the direction is recomputed. This lets a neutral
    dodge be given a direction late.
  - **Slowdown.** From `Window > 0`, with gravity still disabled: if
    `|v| ≥ 1`, then `v −= AirDodgeFriction·unit(v)`; otherwise `v = 0`.

### Waveland snap: 0x1467305a0, the per-frame ground trace

- **Moving down.** In AirDodge the trace starts at the **origin**, not the ECB
  bottom. It sweeps from `origin + 100` down to the origin, with the trace
  type from vt 0xa20 (0x1467200c0). That trace type snaps to platforms because
  `SnapToPlatforms` is set. This is the measured **"100 below"**: any floor
  within 100 units under the origin is caught that frame.
- **Moving up or not at all** (`vy > 0` or `v == 0`) with `StateTimer ≤ 3`:
  - It traces down from the origin by 20.
  - On frame 0 it traces by `FullHopSpeed` instead, if the previous state was
    FullHop or ShortHop (or a backward variant) with `PreviousStateTimer < 2`.

  This covers jump-cancelled wavedashes **(NEW)**.
- **The measured "35 above"** is probably the dodge's own downward
  displacement that frame rather than a separate constant **(uncertain)**.
- **The 60-unit horizontal reach** was not found as a constant. It is probably
  the shape of the sweep, since the trace follows the velocity direction
  **(uncertain)**.

Verdict: the model's numbers are measured windows, and the game's rule is the
trace above. The 100 is confirmed.

---

## Q3. Ground friction and first-frame velocity

### ApplyFrictionGround, 0x14670ae70

```c
if (State == Walk) return;  if (State == Run) return;
if (State == Dash) { if (StateTimer == DashFrames - 1) return; }
else if ((State == RunStop || State == RunTurn) && StateTimer < 2) return;
dbl = (vx*vx > 81.0) && StateInBitmask(State);     // two bitmasks, see below
f = GetGroundFriction();                            // vt 0xd38
if ((State == Attack && attack.FrictionGroundOverride != -1) || dbl) f = f + f;
vx = (vx*vx <= f*f) ? 0 : vx - sign(vx)*f;
```

**Doubling above |v| > 9 only applies in these states:** Idle, ItemThrow*,
JumpSquat, Land, LandingLag, LedgeGrab, LedgeHang, LedgeJumpStart, LedgeRoll,
LedgeStand, Parry, ParryStun, RollForward/Back, RunStop, Shield,
ShieldRelease, ShieldStart, ShieldStun, SpotDodge, TechRollF/B, WalkStop,
WaveLand, Attack, CrouchStart, Crouch, CrouchStand, DashStop, GetupRollF/B,
GrabbedEscape.

- It is **never** doubled in: Dash, RunTurn, WalkTurn, HitstunLand, Teeter,
  TechGround, Knockdown.
- An Attack with its own ground-friction override (attack+0x58 ≠ −1) is
  **always** doubled, at any speed.
- Friction is skipped entirely in:
  - Walk and Run
  - Dash, on its last frame (`DashFrames − 1`)
  - RunStop and RunTurn while `StateTimer < 2`

Verdict: **DIFFERS.**
- The model doubles in every state except Dash. It should use the set above.
- The model holds RunStop/RunTurn for `t < 3`; the game skips friction for
  `t < 2`. The model may count the timer one frame differently, so check that
  before changing anything.
- The model has no skip for the dash's last frame **(NEW)**.

### GetGroundFriction, 0x14671e520 (vt 0xd38)

Checked in this order:
1. The attack override.
2. 0.5 for states 0x50/0x51 and 0x15/0x16.
3. 0.6 for the 0x3b state family.
4. 0.8 for item throws 0x26–0x2c.
5. Otherwise `CD.FrictionGround`.

The exact state names for the fixed values are **(uncertain)**.

### Air friction and gravity

- **ApplyFrictionAir, 0x14670ace0.** Skipped when either:
  - `CanAerialDrift && |vx| < AirSpeedHorizontalMax && stick² ≥ 0.0826`
    (deadzone 0.2875), or
  - the state is AirDodge.

  It uses `FrictionAir`, or the attack override at +0x5c.
- **ApplyGravity, 0x14670b020.** No gravity is applied if either:
  - `vy ≤ −FallSpeedMax` and not in hitstun, or
  - `DisableGravity` is set.

  Otherwise:
  - `g` is Gravity, or HitstunGravity while taking knockback.
  - ShieldBreak uses 0.42 after frame 0.
  - An attack gravity override (attack+0x50) is lerped in.
  - Then `vy = max(vy − g, −FallSpeedMax)`.
- `GetEarlyKnockbackGravityReductionFrames = floor((HitstunGravity − 0.8)·10)`.

### Dash entry, 0x146723e30 case 7

With `D = facing·DashSpeed` and `v = Velocity.x`:

```c
fVar26 = facing * DashSpeed;  half = fVar26 * 0.5;  sum = fVar26 + vx;
// D > 0:  r = max(max(D, vx) clipped to sum, half)
//   v >= 0  ->  max(D, v)
//   v <  0  ->  max(D + v, 0.5*D)
SetVector(Velocity, (r, vy));  SetFloat(InitialDashSpeed, r);
```

Verdict: **DIFFERS** for slides. The model's `SLIDE` case
(`D + 0.2·v` from Idle or WaveLand) is not in Dash entry. Possible causes:
- It comes from friction applied earlier in the same frame.
- It comes from the WaveLand state's own exit **(uncertain)**.

The other two cases agree.

### Dash update, 0x1467459d0 case 7

```c
line = (RunSpeedMax - |InitialDashSpeed|) * (StateTimer / DashFrames) + |InitialDashSpeed|;
v = vx + stickX * DashAcceleration;
v = clamp(v, -line, +line);
```

Verdict: **DIFFERS.**
- **The line ends at `RunSpeedMax` (vt 0xd68), not `DashSpeed`.** The two are
  equal for Loxodont (15/15), which is why the fit couldn't tell them apart.
  They differ for others: Zetterburn 20/18, Wrastor 15.6/18.25, Orcane
  16/19.8.
- The clamp is symmetric (±line), and `StateTimer/DashFrames` is not clamped.
- Friction is applied separately, before this.
- Dash-back cancel: with the stick neutral, `StateTimer < 3` and a ruleset
  flag, the dash goes to Idle.

### Other transitions

- **Pivot.** From Dash or DashStop into WalkTurn, `v = 0.2·v`.
  **AGREES** (PIVOT_KEEP).
- **WalkTurn entry.** No change in velocity.
- **DashStop** (the `0x2e9c == 1` branch): clamp to
  `±max(RunSpeedMax, DashSpeed)`.
- **Run.** `v += (RunSpeedMax·sx − v)·0.2`, clamped to ±RunSpeedMax.
  **AGREES.**
- **Walk.** `v += clamp((WalkSpeedMax·sx − v)·0.5, ±WalkAccelerationMax)`.
  **AGREES.**
- **RunStop.** Entry doesn't change velocity. A hard press opposite within 6
  frames, while `StateTimer < 6`, gives RunTurn.
- **RunTurn.**
  - From `StateTimer > 3`, it adds `facing·RunTurnAcceleration`. This is zero
    if no direction is held and it would speed up.
  - Then it clamps to ±RunSpeedMax.
  - Friction applies from `StateTimer ≥ 2`.
  - Model "accel at t ≥ 4": **AGREES**.

### Landing lag (entering LandingLag, part of CheckLanding / SetState)

- `LandingLagIASAFrame = attack.LandingLagFrames (+0x9c) + ruleset adjust`.
  The ruleset mode is at +0x9ec:
  - mode 1: +4 unless StateFlags bit 16 (`HasHitObject`) is set
  - mode 2: −4 if it is set
  - mode 3: +2 / −2

  Bit 16 is `HasHitObject` in the enum order. Read as "less landing lag if
  the aerial hit something", this is a ruleset option **(uncertain)**.
- `LandingLagDuration = 2·IASA`, unless the attack supplies its own value.

Verdict: **DIFFERS.** The model uses `duration = lag + 23`. The two agree only
when IASA is 23.

---

## Q4. Knockback, hitstun, hitpause, DI and deceleration

### Knockback speed: CalculateUnarmoredKnockbackSpeed, 0x14675afe0 (via 0x14670db90)

```
K    = (P·scale·wmod·0.12 + base)·mult·3
wmod = 255/(Weight + 150)·(1 + IncomingKnockbackMultiplierMinusOne)·global(+0xac8)·(0.5 if abyss armour)
       (1.0 if the hitbox ignores weight, +0x59)
base = BaseKnockback, or lerp(Base, FinalBaseKnockback, frames/duration) if FinalBaseKnockback > 0
mult = (FullChargeKnockbackMultiplier − 1)·charge + 1
       ×0.75 when thrown by a non-grabber; ×CD-global(+0xbc8) when crouching
```

- Grounded victim, angle 201–339: `scale ×= 1 + 0.25·f²`, where
  `f = 1 − (clamp(|270 − a|, 30, 70) − 30)·0.025`.
- If `K ≤ armour`, there is no knockback.

Verdict: **AGREES** with the dragdown formula. The parts the wiki doesn't
cover are the grounded-spike boost, the crouch multiplier and the
FinalBaseKnockback lerp.

### ApplyKnockback, 0x14670b480 (vt 0xb88)

- `KnockbackVelocity = K·(cos, sin)(integer angle)`.
- Let `d = |angle − 270|`.
  - If `d < 90` and the victim is airborne:
    - `KnockbackDecelerationMultiplier = 2 − d/90`
    - hitstun factor `= 0.75 + 0.25·d/90`
  - Otherwise both go back to their defaults.
- `Hitstun = floor(K·(4.07/3)·HitstunMultiplier·(HitfallHitstunMultiplier if hitfall)·factor)`.
  - 4.07/3 = 1.35667 appears as the folded constant 2.7133334.
  - **AGREES** with the 1.3566 fit and the 548/550 matches. The two misses
    are probably the downward-angle factor or hitfall.
- The tumble threshold is `26·ratio`.

### Knockback deceleration: FUN_1467176f0 (via KnockbackDecelerationMultiplier at 0x1b00)

```c
u = kb / |kb|;
if (!grounded) { dx = u.x * -0.54;  dy = u.y * (KnockbackDecelerationMultiplier * -0.54); }
else           { f = ((Attack || Knockdown || state 0x2f/0x30 || (kx*kx > 81 && State != HitstunLand)) ? -2 : -1) * FrictionGround;
                 dx = u.x * f;  dy = u.y * f; }
kx = (kx*kx <= dx*dx) ? 0 : kx + dx;
ky = (ky*ky <= dy*dy) ? 0 : ky + dy;
if (ky > 5 && grabbedBy != -1) ky = max(ky * 0.5, 5.0);
```

Verdict: **AGREES** on 0.54 and on the multiplier applying to y only. It
**DIFFERS** in two ways:
- Each component is zeroed on its own when its step would overshoot. The
  model zeroes the whole vector when `|kb| ≤ d`.
- On the ground the step is FrictionGround, doubled in the cases above, not
  0.54.

### Hitpause: FUN_146701480, plus ApplyHitpause 0x14670b1d0

- `hitpause = clamp(floor(Damage·HitpauseMultiplier·m), 3, 24)`.
- ×0.5 for hit types 26–29 and 30–31.
- 0 if Damage, BaseKnockback or HitpauseMultiplier is 0.
- The victim adds `ExtraHitpauseForOpponent` (0x14675ad20).
- ApplyHitpause keeps the larger of the new and current values. It also
  records the stick angle as a whole degree, or −1 when neutral; this is what
  DI reads.

Verdict: **AGREES** with the wiki.

### DI: GetKnockbackAngleChangeFromDI 0x14671eb30, ChangeKnockbackWithDI 0x14670e6c0

- Let `d = wrap(kbAngle − stickAngle)` into (−180, 180].
- `Δ = |stick|·MaxDI·sin²(d)·(d < 0 ? +1 : −1)`. KnockbackVelocity is rotated
  by Δ.
- There is no DI when the stick is neutral.
- **DI assist.** It applies when there is no ruleset or ruleset flag +0x228 is
  set. A stick within ±23° of perpendicular snaps to exactly perpendicular.
- **MaxDIAngle, 0x14671f500.**
  - 18 when some modifier is active.
  - Otherwise `6 − (clamp(|270 − a|, 70, 90) − 70)·0.3 + 18 + 3·min(max(n, 0), 2)`,
    where `n` is at 0x18a4. This could be a DI-staleness count or a
    DI-strength count **(uncertain)**.
- A bounce off surfaces (0x14670f880) uses ×0.8 and +20.

Verdict: **NEW** for the model.

---

## Q5. Input buffer and hit test

### Buffer: peek FUN_1468611b0(history, action, n), consume FUN_146860e20(history, action, &record, n)

- `InputHistory` (0x21e0) is a **6-slot ring**.
- Peek and consume both look back `n` frames: `(latest − k + 6) % 6` for
  `k = n−1 … 0`, so the **oldest frame is checked first**.
- **Consume clears the action bit in only the first matching slot.** It
  records `(action, k)` at 0x27ac so a rollback can restore it.
- Alias groups:
  - Jump (14) also matches FullHop (15) and ShortHop (16).
  - Shield (18) also matches Shield2–4 (19–21).
- Callers pass `n = 6`, or `n = 4` for item throws.
- Action bits: 12 Attack, 13 Grab, 14 Jump, 15 FullHop, 16 ShortHop,
  17 Parry, 18 Shield, 22 Special, 23 Strong.

Verdict: **AGREES** on the 6-frame buffer. The new rules are oldest-first
matching, single-slot consume and the alias groups.

### Hitbox vs hurtbox test: not resolved

- ProcessHitboxes (0x1466f7fb0) was decompiled but not traced.
- Overlap is reported through `OnHitboxOverlap` (sol thunk 0x14675c2d0). That
  suggests the test uses UE/Chaos shape overlaps (capsules and spheres) rather
  than custom maths.

Next step if needed: follow 0x1466f7fb0 to the overlap query and its
priority and ordering rules.

---

## Model changes this suggests, in priority order

1. **Dash line → RunSpeedMax** (`model.dash`). This affects every character
   whose RunSpeedMax ≠ DashSpeed.
2. **Friction doubling → state set** (`FAST_FRICTION_SPEED`): only the listed
   states, never Dash, RunTurn, WalkTurn or HitstunLand. Always double for an
   attack with its own friction override. Skip friction on the dash's last
   frame.
3. **LandingLagDuration = 2·IASA** instead of `+23`.
4. **Air-dodge angle**: snap strictly inside R, then round to a whole degree.
5. **Knockback decay**: zero each component on its own; use friction on the
   ground.
6. **ECB**: add damping above half height, the 25-unit gap, and the
   MaxEcbBottomYOffset cap. Note that AirDodge entry clears the freeze.
7. **RunStop/RunTurn hold** is 2 frames by the game's timer. Check how the
   model counts the timer before changing it.
8. **The Dash SLIDE 0.2 case** isn't in Dash entry. Look for it in the WaveLand
   exit or in friction ordering before removing it.

---

# Part 2: the hit layer

These sections were added after the first pass, with the same method and
verdict labels. The new decompiles are in the scratchpad (`dc/`), as before.

**Small leaf functions.** REA can't open some small functions because they
aren't in `.pdata`; for example IsInvincible and SetIntangibility both fail
with "No procedure exists". I disassembled those with
`python -P tools/re/dis.py`. The `-P` flag matters: `dis.py` shares its name
with the stdlib `dis` module, and capstone imports that module, so without
`-P` the script shadows it.

**Hitbox record (`FRivalsActiveHitbox`).** These are the 0x70-byte entries in
the victim's hit queue at entity+0x788:

| Offset | Field |
|---|---|
| +0 | bActive |
| +1 | Attack |
| +4 | FramesSinceHitboxCreation |
| +8 | → HitboxAttributes |
| +0x10 | → OnHitProperties |
| +0x20 | HitboxLocation |
| +0x38 | HitboxLocationPrev |
| +0x58 | owner (the attacker's interface at entity+0x2a8) |
| +0x60 | HitboxID |
| +0x64 | FreezeLocationPrev |

**Attribute offsets** (`RivalsHitboxAttributes`):

| Offset | Field |
|---|---|
| +0x08 | BoneName |
| +0x10 | OffsetBoneName |
| +0x18 | Offset (3 doubles) |
| +0x30 | bClampToGameplayPlane |
| +0x31 | InitialInterpolationMode (0 None, 1 Auto, 2 Manual, 3 ManualPermanent) |
| +0x34 | InitialInterpolationBoneName |
| +0x3c | InitialInterpolationOffsetBoneName |
| +0x48 | InitialInterpolationOffset |
| +0x60 | UseCurrentFrameForInterpolation |
| +0x64 | Radius |
| +0x68 | CanRehitAfterXFrames |
| +0x6c | HitResponse (0 Hit, 1 Grab, 2 HitGrab, 3 Detect, 4 DetectAll, 5 KillProjectiles) |
| +0x78 | Groundedness |

**On-hit offsets**, absolute in `RivalsHitboxOnHitProperties`. The advanced
block starts at +0x28.

| Offset | Field |
|---|---|
| +0x08 | Damage |
| +0x57 | bForceFlinch |
| +0x58 | GroundTechable |
| +0x59 | bIgnoresWeight |
| +0x5c | ProjectileInteraction |
| +0x68 | ParryReaction |
| +0x6c | ExtraShieldStun |
| +0x70 | ShieldDamageMultiplier |
| +0x74 | ShieldPushbackMultiplier |
| +0x78 | ShieldHitpauseMultiplier |
| +0x80 | FullChargeDamageMultiplier |
| +0x84 | DriftDiMultiplier |
| +0x88 | FinalBaseKnockback |
| +0x8c | ForceTumble |
| +0x90 | IgnoreInvincibility |
| +0x92 | bIsWindbox |
| +0x93 | bReflectProjectiles |
| +0xa4 | HitstunAnimationStateOverride |

## H1. Hit test

### Pipeline

1. **Hitbox position update, 0x146763400 → 0x14675c880.** Sets each hitbox's
   HitboxLocationPrev.
2. **Query, 0x14685eff0.** An AABB broad phase, then the narrow test
   0x14685e820, against the hurtbox list.
3. **Filter, OnHitboxOverlap 0x14675c2d0.** If the overlap passes, the
   victim's interface slot 0x1f0 (0x14672c990) appends the hitbox to the
   victim's queue at entity+0x788.
4. **Resolve, ProcessHitboxes 0x14672f660** (character version; the sol name
   is ProcessHitboxes). Runs in GameplayTickProcessHitboxes.

### Shape: 3D capsule vs capsule, swept hitbox, strict inequality

- **Hitbox.** A capsule from `HitboxLocationPrev` to `HitboxLocation` with
  radius `Radius` (attr+0x64). With no previous location it is a sphere.

  ```c
  half   = (Loc - LocPrev) * 0.5;   center = Loc - half;   r = *(float*)(attrs + 100);
  ```
- **Hurtbox, built in 0x14685db50.** A physics-asset capsule:
  - `half = 0.5·Length·maxScale` along the body axis, and
    `radius = Radius·maxScale`.
  - It is placed through the bone transform, with x mirrored by facing.
  - Its **depth (world Y) is scaled by 0.33**, for both the center and the
    half-axis:

    ```c
    dVar3 = (dVar3 + dStack_2a0) * 0.33;      // center.y
    dVar22 = dStack_2b8 * 0.33;               // halfAxis.y
    ```
  - Per-hurtbox overrides of radius (+0x1c0), offset (+0x110) and half-axis
    (+0x200) apply when their flags are set.
  - Hurtboxes defined as 2D or Lua shapes use `OffsetFromOrigin`/`2`, take
    the same 0.33 on y, and use HurtboxRadius.
  - **Inactive** hurtboxes (state 13) are skipped. Each hurtbox carries its
    own state, which the filter reads.
- **Narrow test, 0x14685e820.** The full 3D closest distance between the two
  segments. The test is `hit ⇔ dist² < (r_hit + r_hurt)²`, which is
  **strict**. When either half-axis is ≈0 (below 1e-4), it falls back to
  sphere vs capsule (0x14685ef10).

  ```c
  bVar9 = fVar13 * fVar13 == fVar14;  bVar8 = fVar13 * fVar13 < fVar14;  return !bVar8 && !bVar9;
  ```
- **bClampToGameplayPlane applies to the hitbox only.** GetHitboxLocation
  (0x146760ac0) and the previous-location function (0x146760f90) both end
  with:

  ```c
  if (*(char *)(attrs + 0x30) != '\0') loc.y = 0.0;
  ```

  Hurtboxes are never clamped; they get the 0.33 depth squash instead. So the
  test is 3D but close to planar.
- **Hitbox location.** The socket transform of BoneName, plus `Offset`
  rotated by OffsetBoneName (or the bone itself), times the mesh scale.

### Interpolation: how HitboxLocationPrev is chosen

The rule is in 0x14675c880 and 0x146760f90:

- **First frame** (`FramesSinceHitboxCreation == 0`) with mode **None** and
  FreezeLocationPrev unset: `Prev = Loc`, so the hitbox is a sphere.
- **FreezeLocationPrev:** Prev keeps its stored value.
- **Mode Manual or ManualPermanent with UseCurrentFrameForInterpolation:**
  Prev is the InitialInterpolationBone/OffsetBone/Offset point evaluated on
  the **current** pose (0x146763400).
- **Every other case:** Prev is the bone point evaluated on the animation
  sampled at `FrameStartAnimationPosition` (entity+0x468), with
  `FrameStartMeshRotation`. In other words, it is the same bone at last
  frame's animation time.
  - The bone used is the InitialInterpolation one for ManualPermanent, or
    for Manual on frame 0. Otherwise it is the normal BoneName/Offset.
  - The actor position used for Prev looks like the current one, not the
    previous one **(uncertain)**.
- A non-finite result falls back to `Prev = Loc`.

### Priority and order

In ProcessHitboxes 0x14672f660:

- **Global hurtbox state Shielding (5):** every queued hitbox goes to
  ShieldHitbox.
- **Parrying (6):** they go to ParryHitbox.
- **Countering (11):** they go to CounterHitbox.
- **Invulnerable (`GlobalHurtboxState == 1` or `InvulnerabilityFrames > 0`)**
  with no hitbox in the queue having IgnoreInvincibility: the attacker only
  gets "hit something" (type 1) plus hitpause. The victim takes nothing.
- **Otherwise:**
  - Every queued hitbox gets slot 0x8b8 (per-hitbox on-hit).
  - **Exactly one** hitbox applies knockback: the one with the **largest
    knockback speed**. The score is interface slot 0x40, which is
    0x14670db90, the knockback-speed function from Q4.
  - The comparison is `fVar18 < fVar17`, strict, so a tie keeps the earlier
    queue entry. Queue order is the order overlaps were found: attacker
    hitbox order times hurtbox order.
  - Damage is not the tie-break, and neither is hitbox index.

  ```c
  fVar17 = (float)(**(code **)(*plVar8 + 0x40))(plVar8,pcVar14,auStackX_8);
  if (fVar18 < fVar17) { pcVar11 = pcVar14; fVar18 = fVar17; ... }
  ...  ApplyKnockbackFromHitbox(param_1,pcVar11,fVar18,uVar16);
  ```

Verdict: **DIFFERS** from `geometry.py` in three places:
- Hurtboxes are 3D capsules with y×0.33, not projected to X/Z.
- Hitboxes are swept from last frame's pose.
- The test is strict.

The near-miss and overlap disagreements (about 7–9%) are probably sweeps on
fast moves and the y-depth term.

## H2. Who can be hit

### Filter: OnHitboxOverlap 0x14675c2d0

Let `hs` be the overlapped hurtbox's own state (result+0x20) and `resp` the
HitResponse.

- **Intangible (2)** and `resp != DetectAll`: skipped, unless the hitbox has
  **IgnoreInvincibility** (+0x90) or is a projectile-reflecting hitbox.
- **Same team / self:** skipped, unless one side has a friendly-fire flag.
- **Grab (resp 1):** skipped on hurtbox states Invulnerable (1) and
  Unhitgrabbable (4). Ungrabbable (3) blocks a grab unless the victim passes
  the slot 0x188 check and the hitbox attack isn't 0x17–0x19.
- **HitGrab (2):** skipped on Invulnerable. On Unhitgrabbable it needs
  `CanHitgrabKnockedDownOpponents` and the victim in a knockdown state.
- **Already-hit check:** skipped if the attacker's slot 0x170 (0x146762180)
  finds the victim in its **EntitiesHitDuringWindow** list.
- **Groundedness** (attr+0x78), checked against the victim:
  - GroundOnly needs `IsGrounded`.
  - AirOnly needs `!IsGrounded`.
  - GroundOrAir has no check.
  - GroundedAtFrameStartOnly needs `WasGroundedAtFrameStart`
    (0x27bf valid && 0x27be).

  ```c
  if (((g != 0) || IsGrounded) && ((g != 1) || !IsGrounded)) EnqueueHit(...);
  ```

### Invincibility flags

- IsInvincible (0x146728f60):

  ```
  GlobalHurtboxState == Intangible(2) || IntangibilityFrames > 0 || GlobalHurtboxState == Invulnerable(1) || InvulnerabilityFrames > 0
  ```
- IsInvulnerable (0x146728f90):

  ```
  GlobalHurtboxState == 1 || InvulnerabilityFrames > 0
  ```
- Where the values live:
  - `GlobalHurtboxState`: wrapper 0x5a8, value 0x5c4.
  - `IntangibilityFrames`: 0x698, value 0x6b4.
  - `InvulnerabilityFrames`: 0x2800, value 0x281c.
- SetIntangibility (0x1467644a0) and SetInvulnerability (0x146736850) both
  keep `max(new, current)`. SetIntangibility(0) clears.

**Native writers of GlobalHurtboxState on state entry** (SetState
0x146723e30):

| State | Global hurtbox state |
|---|---|
| GetupRollF/B | Intangible |
| GrabbedEscapeJump | Intangible |
| LedgeGrab | Intangible, then Default if a modifier flag is set |
| LedgeRoll / LedgeStand | Intangible |
| Respawn | Intangible |
| LedgeHang | Ungrabbable, plus SetIntangibility(**30**) while the ledge-grab count is under the NumIntangibleLedgeGrabs modifier |
| Grabbed / GrabbedHurt / Knockdown / KnockdownHurt / Thrown | Unhitgrabbable |
| ShieldStart | Shielding |
| Parry | Parrying or ProjectileParrying, from StateTimer 2 (0x1467459d0) |

Other native sources of intangibility:
- Wall tech, ceiling tech and the hitpause wall tech: **14** frames
  (0x14670f880, 0x146712a80).
- Parry success (0x1466f7a17 and nearby).

**Not found in native code:** RollForward/Back, SpotDodge, AirDodge,
TechGround/TechRoll and GetupNeutral never touch these fields in
SetState or the state update. Their intangibility must come from data: the
per-state animation windows (`RivalsHurtboxStateData`
{WindowFrame, HurtboxName, HurtboxState}), or Lua calling SetIntangibility
**(uncertain)**. The data is likely in the state animation assets, which
`tools/sim` hasn't decoded.

### Rehit bookkeeping

- **On a hit**, attacker slot 0x1f8 (0x146735a60) appends
  `{victim entity index, counter = CanRehitAfterXFrames}` to
  **EntitiesHitDuringWindow** (entity+0x370, entries 0xa0 bytes). It also
  sets StateFlags HasHitPlayer, HasHitShield or HasHitObject.
- **Each frame**, 0x146765240 runs this for every entry:
  - if `counter > 0` and the **attacker isn't in hitpause**: `counter −= 1`;
    on reaching 0 the entry is removed and the victim can be hit again.
  - Entries with `CanRehitAfterXFrames = 0` never expire: one hit per window.
- The whole list is cleared in 0x14675dc00. The name says per window; the
  call site was not traced **(uncertain)**.
- Because the already-hit check matches by victim, **any** hitbox of the
  attacker is blocked once one of them has hit, until the entry expires or the
  list is cleared.

## H3. Which hitstun state

ApplyKnockback 0x14670b480. The inputs are K (knockback speed) and the integer
angle `a`.

- **Tumble threshold** `T = 26·ratio`.
  - `ratio` is 1, except for downward angles with `d = |a − 270| < 90`:
    - airborne: `ratio = 0.75 + 0.25·d/90`
    - grounded: `ratio = 0.875 + 0.125·d/90`
- **Tumble branch**, taken if `K > T` or ForceTumble (+0x8c):
  - If the victim was hit while grounded and KnockbackVelocity.y < 0 (not
    FarFromECB and so on): **HitstunBounce** (0x1b) if HitstunDuration ≥ 61,
    else **HitstunBounceLight** (0x1c). Either way CanTech = 1.
  - Otherwise, by angle:
    - `a ∈ [66, 114]`: **HitstunUp** (0x22)
    - `a ∈ [246, 294]`: **HitstunDown** (0x23)
    - anything else: **HitstunHeavy** (0x21)
  - Tumble (0x56) is not entered here. It follows once these states end.
- **Below the threshold:**
  - In Grabbed or GrabbedHurt: GrabbedHurt.
  - In KnockdownStart, Knockdown or KnockdownHurt with a weak hit
    (`!(param_6 > 0.2 && K > T/2)`): **KnockdownHurt** (0x31).
  - Airborne, or KnockbackVelocity.y > 0: **HitstunLight** (0x1f) if
    `K ≤ T/2`, else **HitstunMedium** (0x20).
  - Grounded with non-upward knockback: **FlinchLight** (0x10) if `K ≤ T/2`,
    else **FlinchHeavy** (0x11). **Flinch hitstun is doubled:**
    `HitstunDuration = floor(2·HitstunDuration·f)`, with `f = 0.7` when
    re-flinched by a new attack instance while already flinching, else 1.

  ```c
  uVar16 = 0x11;  if (param_4 <= fVar23 * 0.5) uVar16 = 0x10;  SetState(uVar16);
  SetInt(HitstunDuration, (int)((HitstunDuration + HitstunDuration) * fVar25));
  ```
- **HitstunAnimationStateOverride** (+0xa4), in ApplyKnockbackFromHitbox
  0x14670c130: when non-zero it is written to HitData's override (value
  0x1a2c). That only changes **which animation plays** (0x14671cfc0 uses it in
  place of State). The logic state is unchanged.
- CanTech is set from the hitbox's GroundTechable, except in the bounce
  states, which always set it.

## H4. Landing in hitstun, tech, knockdown

### Tech input

The input code is 0x146718d90 normally, and 0x146742060 during hitpause.

- **What counts as a press:** Shield (18) in the 6-frame buffer. Two ruleset
  options (+0xcc, +0x114) also allow Grab (13) or Parry (17) in the air.
- **Effect:** if `TechLockoutTimer == 0` (0x2fc4), the timer is set to
  **40**.
  - During hitpause it is set to 40 only within the first 2 frames of
    hitpause (`HitpauseDuration − remaining < 2`). Later in hitpause it is
    set to **20**, which is only a lockout.
- **Countdown:** the timer drops by 1 per frame in the timer tick
  (0x14673b462).
- **Success test:** a tech succeeds while `TechLockoutTimer > 20`. That gives
  a **20-frame window after the press, then a 20-frame lockout**.

  ```c
  if (TechLockoutTimer == 0) SetInt(TechLockoutTimer, (HitpauseDuration - remaining < 2) ? 40 : 20);
  ...  if (0x14 < TechLockoutTimer) { /* tech */ }
  ```

### Ground landing, CheckLanding 0x146713220

This branch covers only HitstunLight and HitstunMedium (0x1f/0x20). The other
hitstun states go through slot 0xd90 (bounce or knockdown) **(not traced)**.

Let `r = max(HitstunDuration − StateTimer, 0)`.

- **Landing after the first frames** (`StateTimer > 1` or vy < 0):
  - **Tech** when tech is enabled globally, CanTech is set and
    TechLockoutTimer > 20: TechRollForward (0x50) if forward is held,
    TechRollBackward (0x51) if back is held, else TechGround (0x4f).
  - **Otherwise**, compute the lag:
    - `lag = max(8, min(r, 16))`, when vy ≥ 0 or a float at 0x2780 ≤ −5.333
    - `lag = max(8, 2r)` otherwise

    The float at 0x2780 is InputListener+0x40, possibly stick Y
    **(uncertain)**.
  - HitstunDuration is set to `lag`. The state is **HitstunLand** (0x1d) if
    `lag ≥ 16`, else **HitstunLandLight** (0x1e).
- **Landing on the frame of the hit** (`StateTimer ≤ 1` and vy ≥ 0):
  - `lag = max(8, min(r, 16))`. The cap is 10 if flag 0x2ed4 == 1, and the
    lag is a flat 8 under a game-mode setting.
  - The state is HitstunLand or HitstunLandLight by the same 16 rule. With
    flag 0x2f0c, a knockdown happens instead.
- **Verdict: DIFFERS** from "remaining hitstun halved, capped at 8". The game
  clamps the remaining hitstun to [8, 16], or doubles it with a floor of 8.

### Walls and ceilings in hitstun (0x14670f880)

- Needs TechLockoutTimer > 20.
- **Wall tech:** gives 14 intangibility frames. The result is TechWall
  (0x52), or WallJumpSquat (0x5c) if jump is buffered.
- **Ceiling tech:** TechCeiling (0x4e).
- **No tech:**
  - Velocity is reflected, then `KnockbackVelocity = (0.8·x, 0.8·y + 20)`.
  - HitstunDuration = `max(25, remaining·f)`.
  - The state is WallBounce, HitstunHeavy or HitstunDown.

### Knockdown

State lengths from GetStateLength 0x146721980:
- KnockdownStart: **27**
- KnockdownHurt: **14**
- Knockdown: loops 1:1 until an input or a timeout

The getup options are animation-driven, so their lengths come from animation
length **(not traced further)**.

## H5. Shield and parry

### ShieldHitbox 0x1467384a0

Let `D` be the hitbox damage after charge, from 0x146701a20 (float) and
0x1467013d0 (int):

```
D = Damage·((FullChargeDamageMultiplier − 1)·charge + 1)
```

- **Perfect shield:** ShieldStart with `StateTimer < 4` (and a flag), or
  `PerfectShieldTimer > 0`. Then there is no shield damage and
  PerfectShieldTimer is set to 5.
- **Shield damage:** unless the shield is infinite,

  ```
  ShieldHP −= GlobalShieldDamageMult(+0xb88)·ShieldDamageMultiplier·(0.045·D + 0.68)·D
  ```
- **Pushback**, only while ShieldHP > 0:
  - defender: `(D + 4)·ShieldPushbackMultiplier`, along KnockbackVelocity.x,
    away from the attacker.
  - attacker: `(0.75·D + 1)·ShieldPushbackMultiplier`, applied to a grounded
    attacker that isn't in hitstun.
  - Both values are halved for hit types 0x20 and 0x22.
  - The defender's Velocity.x is halved.
  - An attacker moving toward the defender has its Velocity.x multiplied by
    `1 − 0.5·ShieldPushbackMultiplier`.
- **Shield stun:**

  ```
  stun = max(ExtraShieldStun + max(floor(0.8·D), 1) + 1, 2)
  ```

  It keeps the larger of this and the remaining stun if already in
  ShieldStun. It is stored in ShieldStunDuration (value 0x1ee4), and the state
  becomes ShieldStun (0x4a). The sound tier is picked by stun < 6, 6–8 and
  ≥ 9.

  ```c
  dVar20 = floor((double)iD * 0.8);  if (dVar20 <= 1.0) dVar20 = 1.0;
  dVar20 = ExtraShieldStun + dVar20 + 1.0;  if (dVar20 <= 2.0) dVar20 = 2.0;
  ```

### UpdateShieldHP 0x1467458f0

- **Maximum:** 50.
- **Drain:**
  - Shield or ShieldStart: −5/24 per frame (0.20833)
  - ShieldStun: −5/48 per frame (0.10417)
- **Regeneration:** otherwise +1/30 per frame.
- **Break:** at HP ≤ 0, ShieldHP is set to **25** and the state becomes
  ShieldBreak.
  - ShieldBreak lasts **100** frames.
  - ShieldBreakStun lasts **180** frames.

### Parry

- **Hurtbox state:** Parry sets the hurtbox state to Parrying (or
  ProjectileParrying, by a global setting) at **StateTimer == 2**.
- **State length:** `max(43, animation frames)`.
- **Parry stun:** ParryStun length is `max(40, round(animFrames·x·0.025))`,
  where `x` is stored at 0x2a9c.
- **ParryHitbox** (0x14672e2f0) calls ParrySuccess, slot 0xe30.
- The end of the active window was not found in native code. It is probably
  data **(uncertain)**.

## H6. Animation playback

AnimationPos comes from slot 0x790 = 0x14671cfc0, in seconds, assuming 60 fps.

- **Attack:**

  ```
  pos = (window.AnimStartFrame + window.AnimFrames·(WindowTimer/WindowLength)) / 60
  ```

  So each attack window's animation slice is stretched to the window's length.
- **Looping 1:1 states:** Crouch, Dead, Fall, Idle, Knockdown, LedgeHang,
  ParryFall, Respawn, Run, Shield, Teeter, Tumble, Walk and CubedSpin*. These
  play 1 animation frame per game frame and loop (jump table in 0x146717a90):

  ```
  pos = fmod(StateTimer, animLen)/60
  ```
- **Every other state:**

  ```
  pos = AnimFrames·StateTimer / StateLength(state) / 60
  ```

  `StateLength` is 0x146721980:

  | States | StateLength |
  |---|---|
  | All hitstun, flinch and bounce states, CeilingBounce, WallBounce | **HitstunDuration** (animation stretched to hitstun) |
  | Dash | DashFrames |
  | RunTurn | RunTurnFrames |
  | LandingLag | LandingLagDuration |
  | ShieldStun | ShieldStunDuration |
  | JumpSquat, ShieldStart | 4 |
  | CrouchStart, WalkStop | 6 |
  | LedgeGrab | 7 |
  | KnockdownHurt, LedgeJumpStart | 14 |
  | GrabbedHurt | 20 |
  | KnockdownStart | 27 |
  | Grabbed | 60 |
  | Respawn | 210 |
  | WallJumpSquat | 5 or 60 |
  | Everything else (jumps, rolls, AirDodge, Land, WaveLand, techs, getups, ledge actions, …) | the animation's own frame count, so 1:1 |
- **Overrides:** ShieldBreak after frame 0 uses the HitstunBounce animation,
  and HitstunAnimationStateOverride replaces the state used to pick the
  animation.
- **Order:** UpdateCharacterMesh (0x14673d6b0) poses the mesh at AnimationPos
  and **then** calls UpdateECB (slot 0xeb8). So the ECB uses the same pose,
  with the bones from `CD.EcbBones` (Part 1, Q1).

## H7. DI bonus on repeated hits

MaxDIAngle 0x14671f500:

```
MaxDI = 6 − (clamp(|270 − a|, 70, 90) − 70)·0.3 + 18 + 3·clamp(DuplicateAttackCount, 0, 2)
```

- **The counter** is **HitData.DuplicateAttackCount** (wrapper 0x1888,
  value 0x18a4). SetLastHitboxData 0x1467368a0 updates it on each hit that
  belongs to a *new attack instance*. An attack instance is the attacker's
  +0x314 counter; consecutive hitboxes of one swing don't count.
  - If the attacker is the same player as the previous hit **and** the attack
    is the same one that hit last time (HitData.Attack), the count goes up
    by 1.
  - Otherwise it resets to 0.
  - Entering Grabbed sets it to −1.

  ```c
  if (newInstance) SetInt(DuplicateAttackCount, (samePlayer && hit.Attack == LastAttack) ? Dup + 1 : 0);
  ```
- **Effect:** the second consecutive use of the same move gives +3°, and the
  third and later give +6°.
- **Base:** 24° for angles within 70° of straight down or up
  (|270 − a| ≤ 70), falling to 18° at horizontal.
- **Verdict: NEW.** This explains the measured "+3° sometimes".

## Corrections to Part 1

- **Q4, grounded knockback decay.** The doubled-friction condition uses the
  movement component's slot 0xe8, the global hurtbox state. The `== 5` case is
  **Shielding**, not Knockdown. The knockdown states are the separate `0x2f/0x30`
  test. So shield pushback decays at 2×FrictionGround.

## Model changes this suggests

1. **Hurtboxes.** Make them 3D capsules with y×0.33. Sweep each hitbox from
   its previous-pose position (FrameStartAnimationPosition). Clamp hitbox
   y = 0 when bClampToGameplayPlane is set. Use a strict `<` test.
2. **Hit priority.** Apply only the max-knockback hitbox per victim per frame.
   Block any rehit from the same attacker through EntitiesHitDuringWindow,
   with counters paused during hitpause.
3. **Hitstun state.**
   - Threshold T = 26·ratio.
   - Flinch on the ground (doubled hitstun), Light/Medium in the air.
   - Tumble states split by angle (66–114 up, 246–294 down).
   - Bounce when hit downward while grounded.
4. **HitstunLand.** Lag = clamp(remaining, 8, 16), or max(8, 2·remaining).
   HitstunLandLight below 16.
5. **Tech.** Window of 20 frames after a Shield press, then a 20-frame
   lockout. A press during hitpause after its 2nd frame is only a lockout.
6. **Shield.** Use the formulas above, HP 50, and break reset to 25.
7. **DI.** Add +3° per DuplicateAttackCount, capped at 2.
8. **Animation time.** Stretch hitstun animations over HitstunDuration and
   other fixed-length states over their StateLength. All other states play
   1:1.
9. **Roll, spot-dodge, air-dodge and tech intangibility.** Still unknown; it
   needs the state animation data assets, not the exe.

---

# Part 3: re-checks

## A. Hit priority (corrects H1 "Priority and order")

- **Slot 0x40 (0x14670db90) is the knockback speed, as stated in H1.** It
  computes weight modifier × charge × crouch × spike boost, the same as
  CalculateUnarmoredKnockbackSpeed.
- **The missing step is a dedupe at enqueue time,** in slot 0x1f0 =
  0x14672c990. It runs before ProcessHitboxes, for a HitResponse Hit (0)
  overlap:
  1. Scan the victim's queue.
  2. For an entry from the **same owner** (or one the owner's slot 0xd0 says
     is linked):
     - if the existing entry's **HitboxID** (+0x60) is **lower** than the
       new one's, drop the new hitbox;
     - otherwise remove the existing entry and append the new one.

  ```c
  if (entry.owner == new.owner || owner->vt0xd0(new.owner)) {
      if (entry.HitboxID < new.HitboxID) return;      // keep lower id
      RemoveAt(queue, i);                              // replace
  }
  ... Append(queue, new);
  ```
- **Result:** the queue holds **at most one hitbox per attacker: the lowest
  HitboxID**, which is the first listed one. The max-knockback choice in
  ProcessHitboxes only decides between different attackers or owners, such
  as a character and its projectile when they aren't linked.
- This matches the replays' first-listed winner (194/206). The remaining
  cases are probably HitboxID order not matching list order, or a
  linked-owner case **(uncertain)**.
- **Other responses:**
  - Grab and HitGrab (1/2) go to a separate grab list, sorted by squared XZ
    distance (+10000 if slot 0xa90 is false).
  - Detect and DetectAll (3/4) call the owner's slot 0x30 directly.

## B. DuplicateAttackCount gating (corrects H7)

`HitData.Attack` (value 0x1714, slot 0x788) is **shared**: it holds both the
entity's own current attack and the last attack that hit it.

| Writer | What it writes |
|---|---|
| SetState 0x146736d60, given an attack (3rd argument ≠ 0, i.e. the entity starts its own attack) | `HitData.Attack = attack` **and DuplicateAttackCount = −1**. Starting **any** attack resets the count. |
| SetState, any new state ≠ Attack | If `!IsInHitstun()` for the new state, and it isn't Grabbed, GrabbedHurt, LandingLag, ParryStun or Thrown: `HitData.Attack = 0` (cleared; the count is untouched). |
| ApplyKnockbackFromHitbox 0x14670c130 | After SetLastHitboxData, sets `HitData.Attack = hitbox.Attack` (not in GrabbedHurt). |
| SetState case Grabbed (0x146723e30) | DuplicateAttackCount = −1. |
| ApplyKnockbackFromThrow 0x14670d2a0 | Also reads and writes it (not decoded). |

IsInHitstun (0x146728920) is true for:
- CeilingBounce, HitstunBounce/Light, HitstunLight, Medium, Heavy, Up and
  Down, KnockdownStart, KnockdownHurt, Tumble, WallBounce;
- FlinchLight/Heavy and HitstunLand/Light, **only while
  `StateTimer < HitstunDuration/2`**.

```asm
cmp sil, 2 ; je skip            ; new state == Attack -> skip
call IsInHitstun ; jne skip
bt 0x4000004010000009, state-0x17 ; jb skip   ; Grabbed/GrabbedHurt/LandingLag/ParryStun/Thrown
SetInt(HitData.Attack, 0)
```

**Rule.** SetLastHitboxData runs before Attack is overwritten. On a hit from a
new attack instance:

```
Dup = (samePlayer && hit.Attack == HitData.Attack) ? Dup + 1 : 0
```

so +1 needs **all** of:
1. the same player as the previous hit;
2. a new attack instance (the attacker's AttacksPerformed differs from the
   victim's stored last instance);
3. the same attack enum;
4. the victim has **not left hitstun to a non-hitstun state** since the last
   hit, and has **not started any attack** of its own.

Leaving hitstun clears Attack, so the next hit gives 0. Starting an attack
gives −1, and the next hit then gives 0.

This explains "−1 before, 0 after" and the 9/109 rate: +1 only happens in
true combos with the same move.

## C. Not done

The hitstun-landing path through slot 0xd90 (= 0x146723b60) and the exact SDI
rule were **not traced**; I ran out of time.
