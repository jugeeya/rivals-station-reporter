#!/usr/bin/env node
// Render the moments a replay review cites as GIFs, using Sandbert's Space
// (https://github.com/sillypears/Sandbert-s-Basement, by sillypears, used with
// permission) as the renderer.
//
//   node tools/clips/render-clips.mjs --site <Sandbert's Space checkout> \
//       --clips review-clips.json [--review review.md [--link]] [--out clips/] \
//       [--before 3] [--after 1.5] [--fps 30] [--width 720] [--only 'G1 replay 1:56']
//
// --clips is what `replay-review --clips` writes: every moment the report
// cites, with its file and frame. With --review, only the moments that
// review mentions are rendered (it matches "G1 replay 1:56 (game 1:27)" and
// the like); --link then adds a [clip](...) link after each one in the
// review. Without --review every cited moment is rendered.
//
// Everything stays on this machine: the site and the replays are served on
// 127.0.0.1 to a headless Chrome that can't resolve any other host, and the
// GIFs are written by ffmpeg.

import { createServer } from "node:http";
import { readFileSync, writeFileSync, mkdirSync, mkdtempSync, rmSync, existsSync, statSync } from "node:fs";
import { join, resolve, extname, relative, dirname } from "node:path";
import { tmpdir } from "node:os";
import { spawn, spawnSync } from "node:child_process";

// ------------------------------------------------------------------ args
const argv = process.argv.slice(2);
const opt = (name, def) => {
  const i = argv.indexOf(name);
  if (i < 0) return def;
  const v = argv[i + 1];
  argv.splice(i, 2);
  return v;
};
const flag = (name) => {
  const i = argv.indexOf(name);
  if (i < 0) return false;
  argv.splice(i, 1);
  return true;
};
const only = [];
for (let v; (v = opt("--only")) !== undefined; ) only.push(v);
const site = opt("--site");
const clipsPath = opt("--clips");
const reviewPath = opt("--review");
const link = flag("--link");
const before = Number(opt("--before", "3"));
const after = Number(opt("--after", "1.5"));
const fps = Number(opt("--fps", "30"));
const width = Number(opt("--width", "960"));
const chrome = opt("--chrome", process.env.CHROME || "google-chrome");
const outDir = resolve(opt("--out", reviewPath ? join(dirname(reviewPath), "clips") : "clips"));
if (!site || !clipsPath || argv.length) {
  console.error("usage: render-clips.mjs --site DIR --clips FILE [--review FILE [--link]] [--out DIR] [--before S] [--after S] [--fps N] [--width PX] [--only REF]...");
  process.exit(2);
}
if (!existsSync(join(site, "index.html")) || !existsSync(join(site, "rivals-replay.js"))) {
  console.error(`${site} doesn't look like a Sandbert's Space checkout (no index.html / rivals-replay.js)`);
  process.exit(2);
}

// ------------------------------------------------------------------ which moments
const cited = JSON.parse(readFileSync(clipsPath, "utf8"));
const slug = (c) => `S${c.set}-G${c.game}-${c.replay.replace(":", "m")}s`;

// A reference in the review: "G1 replay 1:56 (game 1:27)", "replay 13:02",
// "1:46 (game 1:17)" (continuing a list), "G3 replay 10:54, game 2:38".
const REF = /(?:\b(G\d) )?(?:replay )?\b(\d{1,2}:\d\d)(?: \(game (\d{1,2}:\d\d)\)|, game (\d{1,2}:\d\d))?/g;
function refsIn(text) {
  const out = [];
  let lastG = null;
  for (const line of text.split("\n")) {
    REF.lastIndex = 0;
    for (let m; (m = REF.exec(line)); ) {
      const [whole, g, replay, game1, game2] = m;
      const game = game1 || game2;
      const isReplay = /replay /.test(whole);
      if (!isReplay && !game) continue; // a bare clock time (17:27) isn't a reference
      if (g) lastG = g;
      out.push({ text: whole, g: g || (isReplay ? null : lastG), replay, game, end: m.index + whole.length, line });
    }
  }
  return out;
}
function resolveRef(r, preferSet) {
  let c = cited.filter((x) => x.replay === r.replay && (!r.game || x.game_time === r.game) && (!r.g || `G${x.game}` === r.g));
  if (c.length > 1 && preferSet) {
    const p = c.filter((x) => x.set === preferSet);
    if (p.length) c = p;
  }
  // several cited moments in the same second of the same game: start at the first
  const keys = new Set(c.map((x) => `${x.set}/${x.game}`));
  if (keys.size !== 1) return null;
  return c.sort((a, b) => a.frame - b.frame)[0];
}

let wanted;
let reviewRefs = [];
if (reviewPath) {
  reviewRefs = refsIn(readFileSync(reviewPath, "utf8"));
  // the set most refs point at wins ties ("G1" alone is ambiguous across sets)
  const votes = {};
  for (const r of reviewRefs) for (const x of cited) if (x.replay === r.replay && (!r.game || x.game_time === r.game)) votes[x.set] = (votes[x.set] || 0) + 1;
  const preferSet = Number(Object.entries(votes).sort((a, b) => b[1] - a[1])[0]?.[0]);
  for (const r of reviewRefs) {
    r.clip = resolveRef(r, preferSet);
    if (!r.clip) console.error(`no unique cited moment for "${r.text}" — skipped`);
  }
  const m = new Map();
  for (const r of reviewRefs) if (r.clip) m.set(slug(r.clip), r.clip);
  wanted = [...m.values()];
} else {
  const m = new Map();
  for (const c of cited) if (!m.has(slug(c))) m.set(slug(c), c);
  wanted = [...m.values()];
}
if (only.length) wanted = wanted.filter((c) => only.some((o) => `G${c.game} replay ${c.replay}` === o || slug(c) === o));
console.error(`${wanted.length} clip(s) to render`);

// ------------------------------------------------------------------ local server
const files = [...new Set(wanted.map((c) => c.path))];
const TYPES = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml", ".png": "image/png", ".json": "application/json", ".webp": "image/webp", ".woff2": "font/woff2" };
const siteRoot = resolve(site);
const server = createServer((req, res) => {
  const url = new URL(req.url, "http://x");
  let p;
  const rpl = url.pathname.match(/^\/__rpl\/(\d+)\.rpl$/);
  if (rpl) p = files[Number(rpl[1])];
  else {
    p = resolve(siteRoot, "." + decodeURIComponent(url.pathname === "/" ? "/index.html" : url.pathname));
    if (relative(siteRoot, p).startsWith("..")) p = null;
  }
  if (!p || !existsSync(p) || !statSync(p).isFile()) {
    res.writeHead(404).end();
    return;
  }
  res.writeHead(200, { "content-type": TYPES[extname(p)] || "application/octet-stream" }).end(readFileSync(p));
});
await new Promise((ok) => server.listen(0, "127.0.0.1", ok));
const origin = `http://127.0.0.1:${server.address().port}`;

// ------------------------------------------------------------------ headless chrome over CDP
const profile = mkdtempSync(join(tmpdir(), "render-clips-"));
const proc = spawn(chrome, [
  "--headless=new", "--remote-debugging-port=0", `--user-data-dir=${profile}`, "--no-first-run", "--no-default-browser-check",
  "--disable-extensions", "--disable-sync", "--disable-background-networking", "--force-device-scale-factor=1",
  "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1", "--window-size=1600,1000", "about:blank",
], { stdio: ["ignore", "ignore", "pipe"] });
const wsUrl = await new Promise((ok, fail) => {
  let buf = "";
  proc.stderr.on("data", (d) => {
    buf += d;
    const m = buf.match(/DevTools listening on (ws:\/\/\S+)/);
    if (m) ok(m[1]);
  });
  proc.on("exit", (c) => fail(new Error(`chrome exited (${c}): ${buf}`)));
});
const browser = new WebSocket(wsUrl);
await new Promise((ok) => browser.addEventListener("open", ok, { once: true }));
let nextId = 1;
const pending = new Map();
browser.addEventListener("message", (e) => {
  const m = JSON.parse(e.data);
  if (m.id && pending.has(m.id)) {
    const { ok, fail } = pending.get(m.id);
    pending.delete(m.id);
    m.error ? fail(new Error(m.error.message)) : ok(m.result);
  }
});
const send = (method, params = {}, sessionId) =>
  new Promise((ok, fail) => {
    const id = nextId++;
    pending.set(id, { ok, fail });
    browser.send(JSON.stringify({ id, method, params, sessionId }));
  });
const { targetId } = await send("Target.createTarget", { url: "about:blank" });
const { sessionId } = await send("Target.attachToTarget", { targetId, flatten: true });
const page = (m, p) => send(m, p, sessionId);
const evaluate = async (expr) => {
  const r = await page("Runtime.evaluate", { expression: expr, awaitPromise: true, returnByValue: true });
  if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || r.exceptionDetails.text);
  return r.result.value;
};
await page("Page.enable");
await page("Runtime.enable");
await page("Emulation.setDeviceMetricsOverride", { width: 1600, height: 1000, deviceScaleFactor: 1, mobile: false });

async function open(path) {
  const idx = files.indexOf(path);
  await page("Page.navigate", { url: `${origin}/?src=${encodeURIComponent(`${origin}/__rpl/${idx}.rpl`)}` });
  for (let t = 0; t < 600; t++) {
    await new Promise((ok) => setTimeout(ok, 250));
    const s = await evaluate(`typeof R !== "undefined" && R && !busy ? R.frame_count : 0`).catch(() => 0);
    if (s) {
      // only the game: no drawing tools or move-list button over it
      await evaluate(`document.head.insertAdjacentHTML("beforeend",
        "<style>#inkbtn,#hlbtn,#inkundo,#movesbtn,#zoomreset{display:none!important}#hud.hasmoves{padding-left:16px;padding-right:16px}</style>")`);
      return;
    }
  }
  throw new Error(`timed out decoding ${path}`);
}

// ------------------------------------------------------------------ render
mkdirSync(outDir, { recursive: true });
const byFile = new Map();
for (const c of wanted) byFile.set(c.path, [...(byFile.get(c.path) || []), c]);
const step = Math.max(1, Math.round(60 / fps));
const rendered = new Map();
try {
  for (const [path, clips] of byFile) {
    console.error(`decoding ${path.split("/").pop()} in Sandbert's Space…`);
    await open(path);
    // the frame index the site uses for each GameplayFrame
    const gfs = await evaluate(`Array.from(R.gameplay_frame)`);
    for (const c of clips) {
      const at = gfs.findIndex((g) => g >= c.gameplay_frame);
      if (at < 0) { console.error(`  ${slug(c)}: gameplay frame ${c.gameplay_frame} not in the replay — skipped`); continue; }
      const from = Math.max(0, at - Math.round(before * 60)), to = Math.min(gfs.length - 1, at + Math.round(after * 60));
      const tmp = mkdtempSync(join(tmpdir(), "clip-"));
      let n = 0;
      for (let f = from; f <= to; f += step) {
        // the stage view and the percent HUD under it
        const box = await evaluate(`(setFrame(${f}), (() => {
          const a = document.getElementById("stage").getBoundingClientRect(), b = document.getElementById("hud").getBoundingClientRect();
          return { x: a.left, y: a.top, w: a.width, h: Math.max(a.bottom, b.bottom) - a.top };
        })())`);
        const { data } = await page("Page.captureScreenshot", { format: "png", clip: { x: box.x, y: box.y, width: box.w, height: box.h, scale: 1 } });
        writeFileSync(join(tmp, `${String(n++).padStart(5, "0")}.png`), Buffer.from(data, "base64"));
      }
      const gif = join(outDir, `${slug(c)}.gif`);
      const vf = `fps=${fps},scale=${width}:-1:flags=lanczos,split[a][b];[a]palettegen=max_colors=96:stats_mode=diff[p];[b][p]paletteuse=dither=bayer:bayer_scale=4:diff_mode=rectangle`;
      const ff = spawnSync("ffmpeg", ["-v", "error", "-y", "-framerate", String(fps), "-i", join(tmp, "%05d.png"), "-vf", vf, "-loop", "0", gif]);
      rmSync(tmp, { recursive: true, force: true });
      if (ff.status !== 0) { console.error(`  ${slug(c)}: ffmpeg failed: ${ff.stderr}`); continue; }
      rendered.set(slug(c), gif);
      console.error(`  ${slug(c)}: G${c.game} replay ${c.replay} (game ${c.game_time}) → ${relative(process.cwd(), gif)} (${(statSync(gif).size / 1e6).toFixed(1)} MB)`);
    }
  }
} finally {
  browser.close();
  const exited = new Promise((ok) => proc.once("exit", ok));
  proc.kill();
  await exited;
  server.close();
  rmSync(profile, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
}

// ------------------------------------------------------------------ link them from the review
if (reviewPath && link) {
  const lines = readFileSync(reviewPath, "utf8").split("\n");
  const refs = refsIn(lines.join("\n"));
  let k = 0, added = 0;
  // refsIn walks lines in order; re-walk to splice links in from the end of each line
  for (let i = 0; i < lines.length; i++) {
    const here = [];
    while (k < refs.length && refs[k].line === lines[i]) here.push({ ...refs[k], clip: reviewRefs[k]?.clip }), k++;
    for (const r of here.reverse()) {
      if (!r.clip || !rendered.has(slug(r.clip))) continue;
      const rest = lines[i].slice(r.end);
      if (/^ \[clip\]/.test(rest)) continue;
      const rel = relative(dirname(reviewPath), rendered.get(slug(r.clip)));
      lines[i] = lines[i].slice(0, r.end) + ` [clip](${rel})` + rest;
      added++;
    }
  }
  writeFileSync(reviewPath, lines.join("\n"));
  console.error(`linked ${added} reference(s) in ${reviewPath}`);
}
