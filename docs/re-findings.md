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
