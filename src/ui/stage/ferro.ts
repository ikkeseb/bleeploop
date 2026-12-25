import { LANES, feed } from './stage-feed';
import { DUB, INPUT, PLAY, REC, picture } from './picture';
import { LIVE, spring, trail, voice, type Sound } from './stage-sound';

/**
 * FERRO: a black lake of ferrofluid in studio light with a magnet under it for each lane. The lanes stand in an arc,
 * lane 1 at the left, and the live input in front of them, a player before the band. All that a crown does is its
 * own lane's: a sound shoots its middle spikes up, runs out through the rest and on over the lake as rings, with
 * light in the state's colour welling up between them. A low voice raises few and heavy spikes, a high one many
 * fine ones. Muted or stopped it melts flat and leaves its place open; an empty lane has none, so one loop fills
 * the picture.
 */
const CROWNS = LANES + 1;
const APART = 1; // between two lanes' magnets, and how far they step back and forth
const STEP = 0.52;
const SPAN = 3.1; // how far out a sound is followed
const SPEED = 1.55; // its way out, units/s
const SAMPLES = 32;
/** In `U`: four vec4s a crown from `CROWN`, then its swell, four samples a vec4, from `SWELL`. */
const CROWN = 2;
const SWELL = CROWN + 4 * CROWNS;
const SIZE = SWELL + (CROWNS * SAMPLES) / 4;

const FRAG = `#define uAz U[0].x
#define uEl U[0].y
#define uWide U[0].z  // half the width the crowns take, and half the depth
#define uDeep U[0].w
#define uStrip U[1].x // softbox gain
#define uMid U[1].y   // the middle of the depth
#define uTall U[1].z  // the tallest crown
#define PLACE(i) U[${CROWN} + 4 * (i)]     // x, z, radius, how high it may reach
#define SHAPE(i) U[${CROWN + 1} + 4 * (i)] // the mound's height, the spikes', their spacing, the crown's turn
#define LEAN(i) U[${CROWN + 2} + 4 * (i)]  // the way the spikes lean (x, z), their quiver, their twist (rad a unit up)
#define TONE(i) U[${CROWN + 3} + 4 * (i)]  // the state's light, open (0 melted)
const float SPLAY = 0.3;   // the field's lines spread: outer spikes lean out
const float FOCAL = 2.4;
const float STRIP_I = 9.0;
float uPix;        // a pixel's size at distance 1
vec3 uCamPos, uCamF, uCamR, uCamU, S1C, S2C, PC, RC;
int gI;            // the crown whose cell this is
float gD, gUp, gR, gCell; // (gCell: as far as a step may go before spikes not looked at may stand there)
// distance to the fluid; height over the mound, of its radius; distance from its middle, of its radius

float sq(float x) { return x * x; }
float swell(int i, float r) {
  float x = min(r * ${((SAMPLES - 1) / SPAN).toFixed(5)}, ${(SAMPLES - 1.001).toFixed(3)});
  int k = int(x), at = ${SWELL} + i * ${SAMPLES / 4};
  return mix(U[at + (k >> 2)][k & 3], U[at + ((k + 1) >> 2)][(k + 1) & 3], x - float(k));
}

// A cone from a sphere of r1 at the origin to one of r2 at h along +y (Quilez).
float cone(vec2 q, float r1, float r2, float h) {
  if (h <= r1 - r2) return length(q) - r1;
  float b = (r1 - r2) / h, a = sqrt(1.0 - b * b), k = dot(q, vec2(-b, a));
  if (k < 0.0) return length(q) - r1;
  if (k > a * h) return length(q - vec2(0.0, h)) - r2;
  return dot(q, vec2(a, b)) - r1;
}

// A crown at p, from its own middle: a mound with a field of spikes on it.
float crown(int i, vec3 p) {
  vec4 at = PLACE(i), s = SHAPE(i), lean = LEAN(i);
  float r = length(p.xz) / at.z, in1 = max(1.0 - r * r, 0.0);
  float b = s.x * in1 * sqrt(in1);
  float d = (p.y - b) / sqrt(1.0 + sq(3.0 * s.x / at.z * r * sqrt(in1)));
  gUp = (p.y - b) / at.z; gR = r; gCell = 1e5;
  if (s.y < 0.004 || r > 1.35) return d;
  // the spikes stand on a hexagonal lattice, as ferrofluid's do; look the point up where its field line starts
  float w = s.w + lean.w * p.y;
  vec2 turn = vec2(cos(w), sin(w));
  vec2 l = p.xz / at.z, ln = lean.xy;
  l = vec2(turn.x * l.x + turn.y * l.y, turn.x * l.y - turn.y * l.x);
  ln = vec2(turn.x * ln.x + turn.y * ln.y, turn.x * ln.y - turn.y * ln.x);
  float y = p.y / at.z, dy = max(gUp, 0.0), g = s.z;
  vec2 c0 = (l - ln * dy) / (1.0 + SPLAY * dy);
  for (int k = 0; k < 2; k++) {
    float inc = max(1.0 - dot(c0, c0), 0.0);
    dy = max(y - s.x / at.z * inc * sqrt(inc), 0.0);
    c0 = (l - ln * dy) / (1.0 + SPLAY * dy);
  }
  float rc0 = length(c0);
  gCell = at.z * (0.34 * g + 0.6 * max(dy - 1.45 * s.y / at.z * (0.22 + 0.78 * sq(1.0 - min(rc0, 1.0))), 0.0) + 0.6 * max(rc0 - 0.8, 0.0));
  c0 /= g;
  vec2 ax = vec2(c0.x - 0.57735 * c0.y, 1.1547 * c0.y), f = fract(ax);
  ax = floor(ax);
  float far = step(1.0, f.x + f.y), sp = 1e5;
  for (int v = 0; v < 3; v++) {
    vec2 id = ax + (v == 0 ? vec2(far) : v == 1 ? vec2(1, 0) : vec2(0, 1));
    float h0 = hash12(id + float(i) * 17.0 + 40.0), h1 = hash12(id.yx * 1.7 + float(i) * 9.0 + 80.0);
    vec2 c = (vec2(id.x + 0.5 * id.y, 0.866025 * id.y) + 0.2 * (vec2(h0, h1) - 0.5)) * g;
    float rc = length(c), edge = 1.0 - smoothstep(0.42, 0.74, rc);
    if (edge <= 0.0) continue;
    // tall in the middle, stepping down; each takes the sound as it comes by
    float tall = s.y * edge * (0.22 + 0.78 * sq(1.0 - rc)) * (0.75 + 0.35 * h0);
    tall *= max(swell(i, rc * at.z) + lean.z * (h1 - 0.5), 0.0) / at.z;
    float r1 = 0.4 * g, r2 = 0.06 * g, in2 = max(1.0 - rc * rc, 0.0);
    vec3 axis = normalize(vec3(c.x * SPLAY + ln.x, 1.0, c.y * SPLAY + ln.y).xyz);
    vec3 q = vec3(l.x - c.x, y - s.x / at.z * in2 * sqrt(in2) + r1 * (1.35 + 0.5 * (1.0 - sat(tall / g))), l.y - c.y);
    float al = dot(q, axis);
    sp = smin(sp, cone(vec2(length(q - axis * al), al), r1, r2, tall + r1), 0.1 * g);
  }
  return smin(d, sp * at.z, 0.45 * g * at.z);
}

// A safe step along a ray. A point meets one crown, and only looks as far as the next one's cell.
float fluid(vec3 p) {
  float first = 1e5, second = 1e5;
  gI = 0;
  for (int i = 0; i < ${CROWNS}; i++) {
    vec4 at = PLACE(i);
    if (at.z < 0.02) continue;
    float e = max(length(p.xz - at.xy) - 1.12 * at.z, p.y - at.w);
    if (e < first) { second = first; first = e; gI = i; }
    else second = min(second, e);
  }
  if (first > 0.08) { gD = p.y; gR = 9.0; gUp = 0.0; return min(p.y, first + 0.02); }
  vec4 at = PLACE(gI);
  gD = crown(gI, p - vec3(at.x, 0.0, at.y));
  return min(min(gD, gCell), max(second, 0.0) + 0.03);
}
float solid(vec3 p) { fluid(p); return gD; }

vec3 calcN(vec3 p, float e) {
  const vec2 k = vec2(1.0, -1.0);
  return normalize(k.xyy * solid(p + k.xyy * e) + k.yyx * solid(p + k.yyx * e) +
                   k.yxy * solid(p + k.yxy * e) + k.xxx * solid(p + k.xxx * e));
}

float calcAO(vec3 p, vec3 n) {
  float occ = 0.0, sca = 1.0;
  for (int i = 0; i < 4; i++) {
    float h = 0.015 + 0.045 * float(i);
    occ += (h - solid(p + n * h)) * sca;
    sca *= 0.72;
  }
  return sat(1.0 - 3.2 * occ);
}

// Studio: two warm softbox strips, a faint cool panel, a lit sweep low behind.
float panel(vec3 r, vec3 c, vec3 longAx, vec2 hs, float soft) {
  float z = dot(r, c);
  if (z <= 0.05) return 0.0;
  vec3 u = normalize(longAx - c * dot(longAx, c)), v = cross(c, u);
  vec2 q = vec2(dot(r, u), dot(r, v)) / z;
  return exp(-1.6 * sq(q.x / hs.x) - 1.8 * sq(q.y / (hs.y + soft)));
}
vec3 env(vec3 r, float rough) {
  float s = 0.014 + rough;
  vec3 c = uFloor * (0.5 + 1.3 * sat(r.y)) + vec3(0.03, 0.036, 0.05);
  vec3 lamp = mix(uWarm, vec3(0.8, 0.86, 1.0), 0.6) * STRIP_I * uStrip;
  c += lamp * panel(r, S1C, uCamR * 0.25 - uCamF, vec2(1.25, 0.1), s);
  c += lamp * 0.45 * panel(r, S2C, vec3(0.0, 1.0, 0.0), vec2(0.9, 0.09), s);
  c += vec3(0.55, 0.68, 0.95) * 0.16 * panel(r, PC, vec3(0.0, 1.0, 0.0), vec2(0.9, 0.7), s + 0.15);
  c += vec3(0.62, 0.7, 0.82) * 1.3 * panel(r, RC, uCamR, vec2(2.6, 0.45), s + 0.12);
  return c;
}

// The light a crown sends up between its spikes, at the point the last solid() met.
vec3 well(int i, float up, float r, float deep) {
  vec4 tone = TONE(i);
  float e = swell(i, r * PLACE(i).z), hot = deep * deep * e * e;
  vec3 c = tone.rgb * tone.w * (0.01 + e * e) * deep * deep * exp(-max(up, 0.0) * 7.0);
  return (c * 3.4 + uWarm * hot * deep * 0.5 * exp(-max(up, 0.0) * 12.0)) * (1.0 - smoothstep(0.7, 1.1, r));
}

// Black fluid: a clear coat over next to nothing.
vec3 look(int i, vec3 p, vec3 n, vec3 rd, float ao, float form, float up) {
  float nv = max(-dot(n, rd), 0.0);
  // a spike is a pixel or two wide where it turns away: a full mirror there is a jagged outline
  float F = min(0.045 + 0.955 * pow(1.0 - nv, 5.0), mix(1.0, 0.16, form * smoothstep(0.03, 0.12, up)));
  vec3 c = 0.006 * (uWarm * max(dot(n, S1C), 0.0) * 0.3 * form + 0.05) * ao;
  vec3 r = reflect(rd, n);
  vec4 tone = TONE(i);
  // where a spike runs into the mound the bent fluid mirrors the softboxes as small crescents: damp them
  // (an empty lane has no size, and the open lake may name its place)
  vec4 at = PLACE(i);
  at.z = max(at.z, 0.02);
  vec2 q = (p.xz - at.xy) / at.z;
  float in1 = max(1.0 - dot(q, q), 0.0);
  vec3 dome = normalize(vec3(q.x, 0.0, q.y) * 3.0 * SHAPE(i).x / at.z * sqrt(in1) + vec3(0.0, 1.0, 0.0));
  float bent = form * smoothstep(0.03, 0.25, 1.0 - dot(n, dome)) * (1.0 - smoothstep(0.04, 0.3, up));
  c += env(r, 0.008) * F * mix(0.12, 1.0, ao * ao) * (1.0 - 0.9 * bent);
  // the flanks catch the state's light off the lake
  return c + tone.rgb * tone.w * swell(i, 0.1) * form * F * 2.6 * exp(-sq((r.y + 0.02) / 0.16) - 1.4 * max(up, 0.0)) * ao;
}

/** The camera looks over the lake from the player's side; an upright window looks along the arc instead. */
void aim() {
  float aspect = uRes.x / uRes.y, up = sat((1.0 - aspect) / 0.2);
  float az = uAz + 0.5 * PI * up, el = mix(uEl, 0.95, up);
  float wide = mix(uWide, uDeep + 0.5, up), high = mix(0.55 * uTall + 0.45 * uDeep, uWide * 0.85, up);
  float dist = FOCAL * 2.0 * max(wide / aspect, high) + mix(uDeep * 0.5, 0.6, up);
  vec3 dir = vec3(cos(el) * sin(az), sin(el), cos(el) * cos(az));
  uCamF = -dir;
  uCamR = normalize(cross(uCamF, vec3(0, 1, 0)));
  uCamU = cross(uCamR, uCamF);
  uCamPos = vec3(0.0, 0.4 * uTall, uMid) + dist * dir;
  uPix = 1.0 / (uRes.y * FOCAL);
  mat3 cam = mat3(uCamR, vec3(0, 1, 0), normalize(vec3(dir.x, 0.0, dir.z)));
  S1C = cam * normalize(vec3(-0.62, 0.72, 0.32));
  S2C = cam * normalize(vec3(0.66, 0.52, -0.54));
  PC = cam * normalize(vec3(0.75, 0.25, 0.62));
  RC = cam * normalize(vec3(0.0, -0.22, -1.0));
}

// near: the closest the ray came to a spike it missed, in pixels.
float march(vec3 ro, vec3 rd, float t, float end, out float near) {
  near = 9.0;
  for (int i = 0; i < 120; i++) {
    float d = fluid(ro + rd * t);
    if (gD < 0.0006 * t) return t;
    if (gUp > 0.04 && gR < 2.0) near = min(near, gD / (t * uPix));
    t += d * 0.85;
    if (t > end) break;
  }
  return -1.0;
}

// One sample. edge: how much the point's silhouette may alias (its depth, its crown).
vec3 render(vec2 fc, out vec2 edge) {
  vec2 sp = (fc / uRes - vec2(0.5, 0.52)) * vec2(uRes.x / uRes.y, 1.0);
  vec3 rd = normalize(sp.x * uCamR + sp.y * uCamU + FOCAL * uCamF), ro = uCamPos;
  vec3 bg = uFloor * (0.4 + 0.3 * exp(-dot(sp, sp) * 2.0)), col = bg;
  float top = uTall + 0.05;
  edge = vec2(0.0);
  if (rd.y > -0.01) return bg;
  float start = max((top - ro.y) / rd.y, 0.0), lake = -ro.y / rd.y;
  float near;
  float t = march(ro, rd, start, lake + 0.01, near);
  if (t < 0.0) t = lake;
  vec3 p = ro + rd * t;
  solid(p);
  int id = gI;
  float up = gUp, r = gR;
  // how much of the point is open lake: its rings are light on a mirror, not form
  float open = max(smoothstep(0.86, 1.1, r), 1.0 - TONE(id).w);
  vec3 n = calcN(p, 0.0012 + 0.0002 * t), rings = vec3(0.0);
  if (open > 0.0) {
    vec2 tilt = vec2(0.0);
    for (int i = 0; i < ${CROWNS}; i++) {
      vec4 at = PLACE(i);
      if (at.z < 0.02) continue;
      vec2 to = p.xz - at.xy;
      float d = length(to), e = swell(i, d), fall = exp(-1.1 * max(d - at.z, 0.0)) * smoothstep(0.86, 1.1, d / at.z) * TONE(i).w;
      float front = (swell(i, d + 0.06) - swell(i, max(d - 0.06, 0.0))) * fall;
      tilt += to / max(d, 0.01) * front;
      rings += TONE(i).rgb * TONE(i).w * (sq(front) * 7.0 + 0.02 * e * e * fall) + uWarm * sq(sq(front)) * 5.0 * TONE(i).w;
    }
    n = normalize(n - vec3(tilt.x, 0.0, tilt.y) * 0.32 * open);
  }
  // a silhouette: a near miss, or a spike's flank turned away
  edge = vec2(t, near < 1.2 || (up > 0.04 && -dot(n, rd) < 0.4) ? 2.0 : 1.0 - open);
  float ao = open < 1.0 ? mix(calcAO(p, n), 1.0, open) : 1.0;
  col = look(id, p, n, rd, ao, 1.0 - open, up);
  col += rings * 0.085 * open;
  col += well(id, up, r, 1.0 - ao);
  // the lake runs out into the dark
  float away = length((p.xz - vec2(0.0, uMid)) / vec2(uWide + 0.9, uDeep + 1.3));
  return mix(col, bg, smoothstep(0.75, 1.5, away));
}

void main() {
  aim();
  vec2 edge, e2;
  vec3 col = render(gl_FragCoord.xy, edge);
  // a silhouette or a hard highlight gets three more samples (rotated grid)
  float l = sqrt(dot(1.0 - exp(-col), vec3(0.3, 0.59, 0.11)));
  float step1 = fwidth(edge.x), hard = fwidth(l) * edge.y;
  if (edge.y > 1.5 || step1 * edge.y > 0.05 || hard > 0.1) {
    col = col / (1.0 + dot(col, vec3(0.33)));
    for (int i = 0; i < 3; i++) {
      vec2 off = i == 0 ? vec2(0.406, 0.109) : i == 1 ? vec2(-0.297, 0.297) : vec2(-0.109, -0.406);
      vec3 c = render(gl_FragCoord.xy + off, e2);
      col += c / (1.0 + dot(c, vec3(0.33)));
    }
    col /= 4.0;
    col /= max(1.0 - dot(col, vec3(0.33)), 0.05);
  }
  o = vec4(max(col, 0.0), 1.0);
}`;

const clamp01 = (x: number): number => Math.min(1, Math.max(0, x));
const ease = (dt: number, s: number): number => 1 - Math.exp(-dt / s);

function create(): (s: Sound, u: Float32Array, rgb: Float32Array) => void {
  const az = spring(0.2, 1);
  const wide = spring(0.5, 1, 0.8);
  const deep = spring(0.5, 1, 0.6);
  const mid = spring(0.5, 1);
  const tall = spring(0.5, 1, 1);
  const crowns = Array.from({ length: CROWNS }, () => ({
    share: spring(1.1, 0.85), open: spring(1.4, 0.6), jump: spring(8, 0.42), quiver: spring(9, 0.2), twist: spring(1.5, 0.28), body: spring(1.6, 0.5), grain: 0.5, was: 0.5, turn: 0.5, way: 1, low: true,
  }));
  crowns.forEach((c, i) => {
    c.was = 0;
    c.turn = i * 1.1;
  });
  const past = trail(CROWNS);
  const heard = new Float32Array(CROWNS);
  let beats = 0;

  return (s, u, rgb) => {
    const { dt, t } = s;
    beats = (beats + dt / s.beat) % 1;
    const breath = 0.5 + 0.5 * Math.sin((t * Math.PI * 2) / 6.5);
    let lanes = 0;
    let total = 0;
    for (let i = 0; i < LANES; i++) lanes += voice.there[i];
    // With no loop the lake is the live input's, and at rest it breathes.
    const alone = lanes === 0;
    for (let i = 0; i < CROWNS; i++) {
      const it = crowns[i];
      it.share.step(i === LIVE && alone ? 1 : voice.there[i], dt);
      if (i < LANES) total += Math.max(0, it.share.x);
      it.open.step(i === LIVE && alone ? 1 : voice.open[i], dt);
      const e = voice.shape[i];
      it.jump.step(e, dt);
      // A blow twists the crown, one way and then the other.
      const blow = Math.max(0, e - it.was);
      it.quiver.v += 7 * blow;
      it.twist.v += 11 * blow * it.way;
      if (e > 0.7 && it.low) it.way = -it.way;
      it.low = e > 0.7 ? false : it.low || e < 0.45;
      it.was = e;
      it.twist.step(0, dt);
      it.quiver.step(0, dt);
      it.body.step(voice.level[i], dt);
      it.grain += (clamp01((voice.low[i] - 0.08) / 0.5) - it.grain) * ease(dt, it.share.x < 0.3 ? 0.1 : 3);
      // A sound that stands still rolls outward, a wave a beat.
      const roll = 0.16 * voice.level[i] * Math.sin((beats + 0.21 * i) * Math.PI * 2);
      heard[i] = Math.min(1.25, Math.max(0, it.jump.x + roll));
    }
    past.push(t, heard);

    const loop = Math.PI * 2 * s.phase;
    const front = clamp01(crowns[LIVE].share.x) * clamp01(total);
    let x = -total / 2;
    let high = 0;
    let least = 9;
    let most = -9;
    let side = 0;
    for (let i = 0; i < CROWNS; i++) {
      const it = crowns[i];
      const g = 4 * (CROWN + 4 * i);
      const share = Math.max(0, it.share.x);
      const open = clamp01(it.open.x);
      const r = share * (0.54 + 0.2 * it.grain);
      let z = 0;
      if (i < LANES) {
        x += share / 2;
        const a = x;
        x += share / 2;
        u[g] = a * APART;
        z = -STEP * Math.cos(Math.PI * (a + total / 2 - 0.5)) + 0.07 * a * a;
      } else {
        u[g] = 0;
        z = 1.5 * clamp01(total);
      }
      u[g + 1] = z;
      u[g + 2] = r;
      const body = r * (0.05 + open * (0.15 + 0.34 * clamp01(it.body.x) + (alone ? 0.05 * breath : 0)));
      const spikes = r * open * (0.9 + 0.45 * clamp01(it.body.x) + 0.3 * it.grain) * clamp01(4 * it.body.x) * clamp01(2 * share - 0.9);
      u[g + 4] = body;
      u[g + 5] = spikes;
      u[g + 6] = 0.24 + 0.24 * it.grain;
      it.turn = (it.turn + dt * 0.05) % (Math.PI * 200);
      u[g + 7] = it.turn;
      u[g + 3] = body + spikes * 1.5 + 0.04;
      u[g + 8] = (0.08 + 0.12 * it.body.x) * Math.sin(it.turn * 14 + i * 1.3);
      u[g + 9] = (0.08 + 0.12 * it.body.x) * Math.cos(it.turn * 14 + i * 2.1);
      u[g + 10] = 0.5 * it.quiver.x;
      u[g + 11] = Math.max(-1.6, Math.min(1.6, it.twist.x));
      const kind = i < LANES ? feed.kind[i] : 'live';
      const c = kind === 'live' ? INPUT : kind === 'rec' ? REC : kind === 'dub' ? DUB : PLAY;
      for (let k = 0; k < 3; k++) u[g + 12 + k] += (rgb[c + k] - u[g + 12 + k]) * ease(dt, 0.1);
      u[g + 15] = open * clamp01(share);
      if (share > 0.05) {
        high = Math.max(high, r * 1.7);
        least = Math.min(least, z - r);
        most = Math.max(most, z + r);
        side = Math.max(side, Math.abs(u[g]) + r * 1.15);
      }
      past.fill(i, u, 4 * SWELL + i * SAMPLES, SAMPLES, SPAN / (SAMPLES - 1) / SPEED);
    }
    if (high === 0) least = most = side = 0;
    u[0] = az.step(0.16 * Math.sin(loop), dt);
    u[1] = 0.56 + 0.04 * Math.sin(t * 0.21) + 0.04 * front;
    u[2] = wide.step(Math.max(0.8, side), dt);
    u[3] = deep.step(Math.max(0.5, (most - least) / 2), dt);
    u[4] = 0.8;
    u[5] = mid.step((most + least) / 2, dt);
    u[6] = tall.step(Math.max(0.8, high), dt);
  };
}

export const ferro = picture({ id: 'ferro', name: 'FERRO', frag: FRAG, size: SIZE, share: 0.75, create });
