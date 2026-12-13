#!/usr/bin/env node
// Packs an HTML replay review into one self-contained file that can be passed
// around on its own: every clip and every linked local Markdown file goes inside.
//
//   node tools/clips/bundle-review.mjs reviews/<set>/index.html [--out FILE] [--gif] [--crf 23]
//
// Clips (<img class="clip" src="clips/*.gif"> from render-clips.mjs) become
// H.264 videos (looping, muted, with controls so you can pause and scrub),
// about a sixth the size of the GIFs. --gif keeps the GIFs as they are instead.
// Links to local .md files (like data.md) become a section at the end of the
// page, and the links jump to it. Needs ffmpeg unless --gif is given.
//
// Nothing is uploaded anywhere: this only reads and writes local files.

import { readFileSync, writeFileSync, mkdtempSync, rmSync, existsSync, statSync } from 'node:fs';
import { dirname, resolve, basename, join } from 'node:path';
import { tmpdir } from 'node:os';
import { execFileSync } from 'node:child_process';

const args = process.argv.slice(2);
let input, out, keepGif = false, crf = 23;
for (let i = 0; i < args.length; i++) {
  const a = args[i];
  if (a === '--out') out = args[++i];
  else if (a === '--gif') keepGif = true;
  else if (a === '--crf') crf = Number(args[++i]);
  else if (a === '-h' || a === '--help') { usage(); process.exit(0); }
  else if (!input) input = a;
  else { usage(); process.exit(2); }
}
function usage() {
  console.error('usage: bundle-review.mjs REVIEW.html [--out FILE] [--gif] [--crf 23]');
}
if (!input) { usage(); process.exit(2); }

const inPath = resolve(input);
const base = dirname(inPath);
if (!out) {
  // reviews/<set>/index.html -> reviews/<set>.html; other names get -standalone.
  out = basename(inPath) === 'index.html'
    ? resolve(base, '..', basename(base) + '.html')
    : inPath.replace(/\.html?$/i, '') + '-standalone.html';
}
let html = readFileSync(inPath, 'utf8');
const tmp = mkdtempSync(join(tmpdir(), 'bundle-review-'));

const esc = s => s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');
const attr = (tag, name) => (tag.match(new RegExp(`\\b${name}="([^"]*)"`)) || [])[1];
const mb = n => (n / 1048576).toFixed(1) + ' MB';

let before = 0, after = 0, clips = 0;
try {
  // --- clips -------------------------------------------------------------
  html = html.replace(/<img\b[^>]*\bclass="clip"[^>]*>/g, tag => {
    const src = attr(tag, 'src');
    if (!src || /^(data:|https?:)/.test(src)) return tag;
    const file = resolve(base, src);
    if (!existsSync(file)) { console.error(`missing clip: ${src}`); process.exitCode = 1; return tag; }
    const alt = attr(tag, 'alt') || '';
    before += statSync(file).size;
    clips++;
    if (keepGif || !/\.gif$/i.test(file)) {
      const buf = readFileSync(file);
      after += buf.length;
      const mime = /\.gif$/i.test(file) ? 'image/gif' : /\.webp$/i.test(file) ? 'image/webp' : 'image/png';
      return `<img class="clip" src="data:${mime};base64,${buf.toString('base64')}" alt="${alt}">`;
    }
    const mp4 = join(tmp, `${clips}.mp4`);
    execFileSync('ffmpeg', ['-v', 'error', '-y', '-i', file,
      '-c:v', 'libx264', '-preset', 'slow', '-crf', String(crf), '-pix_fmt', 'yuv420p',
      '-vf', 'scale=trunc(iw/2)*2:trunc(ih/2)*2', '-movflags', '+faststart', '-an', mp4]);
    const buf = readFileSync(mp4);
    after += buf.length;
    console.error(`${basename(file)}: ${mb(statSync(file).size)} -> ${mb(buf.length)}`);
    return `<video class="clip" src="data:video/mp4;base64,${buf.toString('base64')}" ` +
      `autoplay loop muted playsinline controls preload="auto" aria-label="${alt}" title="${alt}"></video>`;
  });

  // --- linked local Markdown files ---------------------------------------
  const docs = new Map();
  html = html.replace(/href="([^":#?]+\.md)"/g, (m, href) => {
    const file = resolve(base, href);
    if (!existsSync(file)) { console.error(`missing link target: ${href}`); return m; }
    if (!docs.has(file)) docs.set(file, 'doc-' + basename(href, '.md').replace(/[^\w-]/g, '-'));
    return `href="#${docs.get(file)}"`;
  });
  let appendix = '';
  for (const [file, id] of docs) {
    appendix += `\n<section class="bundled-doc" id="${id}">\n<details open>\n<summary>${esc(basename(file))}</summary>\n` +
      renderMarkdown(readFileSync(file, 'utf8')) + '\n</details>\n</section>\n';
  }

  const css = `<style>
  figure video.clip { display: block; width: 100%; height: auto; background: #000; }
  .bundled-doc { margin-top: 40px; }
  .bundled-doc summary { cursor: pointer; font-weight: 600; font-size: 1.1em; padding: 6px 0; }
  .bundled-doc table { border-collapse: collapse; margin: 10px 0; font-size: .9em; display: block; overflow-x: auto; }
  .bundled-doc th, .bundled-doc td { border: 1px solid var(--line, #444); padding: 3px 8px; text-align: left; }
  .bundled-doc pre { overflow-x: auto; }
</style>
<script>
  // Only play clips that are on screen, so a dozen videos don't all run at once.
  addEventListener('DOMContentLoaded', () => {
    const io = new IntersectionObserver(es => es.forEach(e =>
      e.isIntersecting ? e.target.play().catch(() => {}) : e.target.pause()), { threshold: 0.25 });
    document.querySelectorAll('video.clip').forEach(v => { v.autoplay = false; v.pause(); io.observe(v); });
  });
</script>
`;
  html = html.replace('</head>', css + '</head>');
  html = appendix ? html.replace(/<\/body>/i, appendix + '</body>') : html;

  // Anything still pointing at a local file won't travel with the page.
  for (const m of html.matchAll(/\b(?:src|href)="(?!data:|https?:|mailto:|#)([^"]+)"/g))
    console.error(`warning: still links to a local file: ${m[1]}`);

  writeFileSync(out, html);
  console.error(`${clips} clip(s): ${mb(before)} -> ${mb(after)}; wrote ${out} (${mb(statSync(out).size)})`);
} finally {
  rmSync(tmp, { recursive: true, force: true });
}

// A small Markdown renderer covering what replay-review writes: headings,
// tables, bullet lists, paragraphs, **bold**, *italic*, `code` and [links](x).
function renderMarkdown(md) {
  const inline = s => esc(s)
    .replace(/`([^`]+)`/g, '<code>$1</code>')
    .replace(/\*\*([^*]+)\*\*/g, '<strong>$1</strong>')
    .replace(/(^|[^*])\*([^*\s][^*]*)\*/g, '$1<em>$2</em>')
    .replace(/\[([^\]]+)\]\(([^)\s]+)\)/g, (m, t, u) =>
      /^(https?:|#)/.test(u) ? `<a href="${u}">${t}</a>` : t);
  const lines = md.replace(/\r\n/g, '\n').split('\n');
  const outp = [];
  let para = [], list = null;
  const flush = () => {
    if (para.length) { outp.push(`<p>${inline(para.join(' '))}</p>`); para = []; }
    if (list) { outp.push(`<${list.tag}>` + list.items.map(i => `<li>${inline(i)}</li>`).join('') + `</${list.tag}>`); list = null; }
  };
  const cells = l => l.trim().replace(/^\||\|$/g, '').split('|').map(c => c.trim());
  for (let i = 0; i < lines.length; i++) {
    const l = lines[i];
    let m;
    if (/^```/.test(l)) {
      flush();
      const code = [];
      while (++i < lines.length && !/^```/.test(lines[i])) code.push(lines[i]);
      outp.push(`<pre><code>${esc(code.join('\n'))}</code></pre>`);
    } else if ((m = l.match(/^(#{1,6})\s+(.*)$/))) {
      flush();
      const n = Math.min(6, m[1].length + 1); // the page already has its own h1
      outp.push(`<h${n}>${inline(m[2])}</h${n}>`);
    } else if (/^\s*\|/.test(l) && i + 1 < lines.length && /^\s*\|[\s:|-]+\|?\s*$/.test(lines[i + 1])) {
      flush();
      const head = cells(l);
      i++;
      const rows = [];
      while (i + 1 < lines.length && /^\s*\|/.test(lines[i + 1])) rows.push(cells(lines[++i]));
      outp.push('<table><thead><tr>' + head.map(c => `<th>${inline(c)}</th>`).join('') + '</tr></thead><tbody>' +
        rows.map(r => '<tr>' + r.map(c => `<td>${inline(c)}</td>`).join('') + '</tr>').join('') + '</tbody></table>');
    } else if ((m = l.match(/^\s*(?:[-*]|(\d+)\.)\s+(.*)$/))) {
      const tag = m[1] ? 'ol' : 'ul';
      if (para.length || (list && list.tag !== tag)) flush();
      list ??= { tag, items: [] };
      list.items.push(m[2]);
    } else if (/^\s+\S/.test(l) && list) {
      list.items[list.items.length - 1] += ' ' + l.trim();
    } else if (!l.trim()) {
      flush();
    } else {
      if (list) flush();
      para.push(l.trim());
    }
  }
  flush();
  return outp.join('\n');
}
