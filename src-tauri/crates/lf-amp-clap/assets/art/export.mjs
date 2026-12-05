// Regenerates every PNG and layout.json in ../ from art.html: node export.mjs
// All baked layers share one palette and a position-fixed dither, so crops composite without seams.
import { createServer } from 'node:http';
import { readFile, writeFile, readdir, rm } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { dirname, resolve, relative, extname } from 'node:path';
import { deflateSync, constants } from 'node:zlib';
import { chromium } from 'playwright';

const art = dirname(fileURLToPath(import.meta.url));
const out = resolve(art, '..');
const root = resolve(art, '../../../../..');
const W = 1100, H = 680;
const STATIC_COLORS = 232; // the rest of the 256 is for the composed renders' moving parts
const DITHER = 5;

/* ---------- PNG ---------- */
const CRC = new Int32Array(256).map((_, n) => {
  let c = n;
  for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
  return c;
});
function chunk(type, data) {
  const body = Buffer.concat([Buffer.from(type), data]);
  let c = -1;
  for (const b of body) c = CRC[(c ^ b) & 255] ^ (c >>> 8);
  const len = Buffer.alloc(4);
  const crc = Buffer.alloc(4);
  len.writeUInt32BE(data.length);
  crc.writeUInt32BE((c ^ -1) >>> 0);
  return Buffer.concat([len, body, crc]);
}
function png(w, h, colorType, bpp, pixels, extra = []) {
  const stride = w * bpp;
  const raw = Buffer.alloc((stride + 1) * h);
  for (let y = 0; y < h; y++) pixels.copy(raw, y * (stride + 1) + 1, y * stride, (y + 1) * stride);
  const idat = [constants.Z_DEFAULT_STRATEGY, constants.Z_FILTERED, constants.Z_RLE]
    .map((strategy) => deflateSync(raw, { level: 9, memLevel: 9, strategy }))
    .sort((a, b) => a.length - b.length)[0];
  const head = Buffer.alloc(13);
  head.writeUInt32BE(w, 0);
  head.writeUInt32BE(h, 4);
  head[8] = 8;
  head[9] = colorType;
  return Buffer.concat([
    Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]),
    chunk('IHDR', head), ...extra, chunk('IDAT', idat), chunk('IEND', Buffer.alloc(0)),
  ]);
}
const indexedPng = (w, h, indices, palette) => png(w, h, 3, 1, indices, [chunk('PLTE', Buffer.from(palette.flat()))]);

/* ---------- palette: median cut, then k-means ---------- */
function histogram(layers) {
  const map = new Map();
  for (const { data } of layers) {
    for (let i = 0; i < data.length; i += 4) {
      const key = (data[i] << 16) | (data[i + 1] << 8) | data[i + 2];
      map.set(key, (map.get(key) ?? 0) + 1);
    }
  }
  // damped counts, so the small accents (lamps, meters, valves) keep their own entries
  return [...map].map(([k, n]) => ({ c: [k >> 16, (k >> 8) & 255, k & 255], n: n ** 0.6 }));
}
const mean = (items) => {
  const sum = [0, 0, 0];
  let n = 0;
  for (const it of items) {
    for (let j = 0; j < 3; j++) sum[j] += it.c[j] * it.n;
    n += it.n;
  }
  return sum.map((s) => s / n);
};
const WEIGHT = [0.9, 1.2, 0.8];
function nearest(palette, r, g, b) {
  let best = 0;
  let bestD = Infinity;
  for (let i = 0; i < palette.length; i++) {
    const p = palette[i];
    const d = (p[0] - r) ** 2 * WEIGHT[0] + (p[1] - g) ** 2 * WEIGHT[1] + (p[2] - b) ** 2 * WEIGHT[2];
    if (d < bestD) {
      bestD = d;
      best = i;
    }
  }
  return best;
}
function buildPalette(items, size) {
  const spread = (box) => {
    const m = mean(box);
    const v = [0, 0, 0];
    for (const it of box) for (let j = 0; j < 3; j++) v[j] += (it.c[j] - m[j]) ** 2 * it.n * WEIGHT[j];
    const axis = v.indexOf(Math.max(...v));
    return { box, axis, score: v[0] + v[1] + v[2] };
  };
  const boxes = [spread(items)];
  while (boxes.length < size) {
    boxes.sort((a, b) => b.score - a.score);
    const { box, axis, score } = boxes[0];
    if (box.length < 2 || score === 0) break;
    box.sort((a, b) => a.c[axis] - b.c[axis]);
    const half = box.reduce((n, it) => n + it.n, 0) / 2;
    let acc = 0;
    let cut = 0;
    while (cut < box.length - 1 && acc < half) acc += box[cut++].n;
    cut = Math.max(1, Math.min(cut, box.length - 1));
    boxes.splice(0, 1, spread(box.slice(0, cut)), spread(box.slice(cut)));
  }
  let palette = boxes.map((b) => mean(b.box));
  for (let pass = 0; pass < 10; pass++) {
    const groups = palette.map(() => []);
    for (const it of items) groups[nearest(palette, ...it.c)].push(it);
    palette = palette.map((p, i) => (groups[i].length ? mean(groups[i]) : p));
  }
  return palette.map((p) => p.map(Math.round));
}
const BAYER = [0, 32, 8, 40, 2, 34, 10, 42, 48, 16, 56, 24, 50, 18, 58, 26, 12, 44, 4, 36, 14, 46, 6, 38, 60, 28, 52, 20, 62, 30, 54, 22,
  3, 35, 11, 43, 1, 33, 9, 41, 51, 19, 59, 27, 49, 17, 57, 25, 15, 47, 7, 39, 13, 45, 5, 37, 63, 31, 55, 23, 61, 29, 53, 21];
// ox/oy are window coordinates, so a crop dithers exactly like the full frame
function mapTo(palette, { data, w, h }, dither, ox = 0, oy = 0) {
  const indices = Buffer.alloc(w * h);
  const cache = new Map();
  for (let y = 0; y < h; y++) {
    for (let x = 0; x < w; x++) {
      const i = (y * w + x) * 4;
      const d = dither * ((BAYER[((y + oy) & 7) * 8 + ((x + ox) & 7)] + 0.5) / 64 - 0.5);
      const r = Math.max(0, Math.min(255, Math.round(data[i] + d)));
      const g = Math.max(0, Math.min(255, Math.round(data[i + 1] + d)));
      const b = Math.max(0, Math.min(255, Math.round(data[i + 2] + d)));
      const key = (r << 16) | (g << 8) | b;
      let idx = cache.get(key);
      if (idx === undefined) cache.set(key, (idx = nearest(palette, r, g, b)));
      indices[y * w + x] = idx;
    }
  }
  return indices;
}

/* ---------- pixels ---------- */
function crop(img, [x, y, w, h]) {
  const data = Buffer.alloc(w * h * 4);
  for (let row = 0; row < h; row++) img.data.copy(data, row * w * 4, ((y + row) * img.w + x) * 4, ((y + row) * img.w + x + w) * 4);
  return { data, w, h };
}
function diffRect(a, b) {
  let x0 = a.w, y0 = a.h, x1 = -1, y1 = -1;
  for (let i = 0; i < a.data.length; i += 4) {
    if (a.data[i] === b.data[i] && a.data[i + 1] === b.data[i + 1] && a.data[i + 2] === b.data[i + 2]) continue;
    const x = (i / 4) % a.w;
    const y = Math.floor(i / 4 / a.w);
    x0 = Math.min(x0, x); x1 = Math.max(x1, x);
    y0 = Math.min(y0, y); y1 = Math.max(y1, y);
  }
  if (x1 < 0) throw new Error('two states render identically');
  return [x0, y0, x1 - x0 + 1, y1 - y0 + 1];
}
const overlaps = ([ax, ay, aw, ah], [bx, by, bw, bh]) => ax < bx + bw && bx < ax + aw && ay < by + bh && by < ay + ah;

/* ---------- run ---------- */
const TYPES = { '.html': 'text/html', '.ttf': 'font/ttf' };
const server = createServer(async (req, res) => {
  const file = resolve(root, `.${new URL(req.url, 'http://x').pathname}`);
  try {
    if (relative(root, file).startsWith('..')) throw new Error('outside');
    const body = await readFile(file);
    res.writeHead(200, { 'content-type': TYPES[extname(file)] ?? 'application/octet-stream' }).end(body);
  } catch {
    res.writeHead(404).end();
  }
});
await new Promise((done) => server.listen(0, '127.0.0.1', done));
const browser = await chromium.launch();
try {
  const page = await browser.newPage();
  const errors = [];
  page.on('pageerror', (e) => errors.push(e));
  await page.goto(`http://127.0.0.1:${server.address().port}/${relative(root, art)}/art.html`);
  await page.evaluate('ready');
  const pixels = async (expr) => {
    const r = await page.evaluate(`(() => { const c = ${expr}; const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data;
      let s = ''; for (let i = 0; i < d.length; i += 32768) s += String.fromCharCode.apply(null, d.subarray(i, i + 32768));
      return { w: c.width, h: c.height, b64: btoa(s) }; })()`);
    return { w: r.w, h: r.h, data: Buffer.from(r.b64, 'base64') };
  };
  const frame = (pedalOn, cabOn, preset) => pixels(`renderStatic(${JSON.stringify({ pedalOn, cabOn, preset })})`);

  const base = await frame(true, true, -1);
  const pedalOff = await frame(false, true, -1);
  const cabOff = await frame(true, false, -1);
  const pedalRect = diffRect(base, pedalOff);
  const cabRect = diffRect(base, cabOff);
  if (overlaps(pedalRect, cabRect)) throw new Error(`pedal ${pedalRect} and cab ${cabRect} crops overlap`);
  const layers = [
    { file: 'bg.png', rect: [0, 0, W, H], img: base },
    { file: 'pedal-off.png', rect: pedalRect, img: crop(pedalOff, pedalRect) },
    { file: 'cab-off.png', rect: cabRect, img: crop(cabOff, cabRect) },
  ];
  for (let i = 0; i < 4; i++) {
    const on = await frame(true, true, i);
    const rect = diffRect(base, on);
    layers.push({ file: `preset-${i}.png`, rect, img: crop(on, rect) });
  }
  // the three crops over bg must equal the real both-off frame, pixel for pixel
  const bothOff = await frame(false, false, -1);
  const check = Buffer.from(base.data);
  for (const l of layers.slice(1, 3)) {
    const [x, y, w, h] = l.rect;
    for (let row = 0; row < h; row++) l.img.data.copy(check, ((y + row) * W + x) * 4, row * w * 4, (row + 1) * w * 4);
  }
  if (!check.equals(bothOff.data)) throw new Error('crops do not composite to the both-off frame');

  for (const f of await readdir(out)) if (f.endsWith('.png')) await rm(resolve(out, f));
  const palette = buildPalette(histogram(layers.map((l) => l.img)), STATIC_COLORS);
  const files = {};
  for (const l of layers) {
    files[l.file] = indexedPng(l.img.w, l.img.h, mapTo(palette, l.img, DITHER, l.rect[0], l.rect[1]), palette);
    await writeFile(resolve(out, l.file), files[l.file]);
  }

  const layout = await page.evaluate('LAYOUT');
  const at = (file) => {
    const [x, y, w, h] = layers.find((l) => l.file === file).rect;
    return { file, x, y, w, h };
  };
  layout.images = { bg: 'bg.png', pedal_off: at('pedal-off.png'), cab_off: at('cab-off.png') };
  layout.presets = layout.presets.map((p) => ({ ...p, active: at(`preset-${p.index}.png`) }));

  layout.atlases = {};
  const names = await page.evaluate('Object.keys(ATLASES)');
  for (const name of names) {
    const meta = await page.evaluate((n) => {
      const a = (0, eval)(`renderAtlas(ATLASES.${n})`);
      window.lastAtlas = a.canvas;
      return a.meta;
    }, name);
    const img = await pixels('window.lastAtlas');
    const file = `atlas-${name.replace('_', '-')}.png`;
    files[file] = png(img.w, img.h, 6, 4, img.data);
    await writeFile(resolve(out, file), files[file]);
    layout.atlases[name] = { file, ...meta };
  }
  // one line per short array or leaf object keeps the file readable and small
  const json = JSON.stringify(layout, null, 1).replace(/[[{][^[\]{}]*[\]}]/g, (m) => m.replace(/\n\s*/g, ' '));
  await writeFile(resolve(out, 'layout.json'), `${json}\n`);

  // composed references: the written PNGs, composited as the plugin does it
  const url = (file) => `data:image/png;base64,${files[file].toString('base64')}`;
  const urls = Object.fromEntries(Object.keys(files).map((f) => [f, url(f)]));
  const crunch = { input: 0, gate: 3, output: -3, drive: 6.5, tone: 5, level: 7, gain: 6, bass: 5, mid: 6.5, treble: 5.5 };
  const states = {
    'composed-on.png': { od: true, cab: true, preset: 1, values: crunch, meters: { input: { db: -12, clip: false }, output: { db: -6, clip: false } } },
    'composed-off.png': { od: false, cab: false, preset: -1, values: { ...crunch, gate: 0, input: 4.5 }, meters: { input: { db: -3, clip: true }, output: { db: -24, clip: false } } },
  };
  for (const [file, state] of Object.entries(states)) {
    await page.evaluate(async ({ urls, layout, state }) => {
      const load = async (src) => {
        const i = new Image();
        i.src = src;
        await i.decode();
        return i;
      };
      const [canvas, c] = (0, eval)('surface()');
      c.drawImage(await load(urls['bg.png']), 0, 0);
      const stamp = async (s) => c.drawImage(await load(urls[s.file]), s.x, s.y);
      if (!state.od) await stamp(layout.images.pedal_off);
      if (!state.cab) await stamp(layout.images.cab_off);
      if (state.preset >= 0) await stamp(layout.presets[state.preset].active);
      const atlases = {};
      for (const [n, a] of Object.entries(layout.atlases)) atlases[n] = { meta: a, image: await load(urls[a.file]) };
      (0, eval)('drawMoving')(c, layout, atlases, state);
      window.lastComposed = canvas;
    }, { urls, layout, state });
    const img = await pixels('window.lastComposed');
    // static colours stay exact; only the moving parts need new entries
    const known = new Set(palette.map(([r, g, b]) => (r << 16) | (g << 8) | b));
    const rest = histogram([img]).filter(({ c }) => !known.has((c[0] << 16) | (c[1] << 8) | c[2]));
    const far = rest.map((it) => {
      const p = palette[nearest(palette, ...it.c)];
      return { c: it.c, n: it.n * (1 + (it.c[0] - p[0]) ** 2 + (it.c[1] - p[1]) ** 2 + (it.c[2] - p[2]) ** 2) };
    });
    const full = [...palette, ...buildPalette(far, 256 - palette.length)];
    await writeFile(resolve(out, file), indexedPng(img.w, img.h, mapTo(full, img, 0), full));
  }
  if (errors.length) throw errors[0];

  let total = 0;
  for (const f of (await readdir(out)).sort()) {
    if (!/\.(png|json)$/.test(f)) continue;
    const size = (await readFile(resolve(out, f))).length;
    total += size;
    console.log(String(size).padStart(8), f);
  }
  console.log(String(total).padStart(8), 'total');
  console.log('pedal crop', pedalRect.join(','), '| cab crop', cabRect.join(','));
} finally {
  await browser.close();
  server.close();
}
