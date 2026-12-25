import { LANES, feed } from './stage-feed';
import { DUB, INPUT, PLAY, REC, picture } from './picture';
import { LIVE, spring, voice, type Sound } from './stage-sound';

/**
 * FOLD: a heavy pleated sheet of graphite and bone in the dark, cut lengthwise into one strip a lane, lane 1 at the
 * top as on the main screen, and the live input last. All that a strip does is its own lane's: a sound unfolds it
 * from the middle, and runs out along it as a swell with light in its creases; a long wave (a bass, a kick) heaves
 * it toward the player. Muted or stopped it folds up into a dark pack and leaves its place open; an empty lane has
 * none, so one loop is the whole sheet. The light has the lane's state colour.
 */
const STRIPS = LANES + 1;
const LENGTH = 2.7; // half a strip's material, folded out
const SPAN = 3; // how far from the middle a strip can reach
const SPEED = 2.4; // a swell's way out, units/s
const SAMPLES = 32; // along a half strip
const SHUT = 1.7; // how much denser a shut pleat stands than an open one
const OPEN = 0.95;
/** In `U`: three vec4s a strip from `STRIP`, then its swell, two samples a vec4, from `SWELL`. */
const STRIP = 3;
const SWELL = STRIP + 3 * STRIPS;
const SIZE = SWELL + (STRIPS * SAMPLES) / 2;
const PAST = 256; // frames of level kept

const FRAG = `#define uPhi U[0].x
#define uSwing U[0].y
#define uTwist U[0].z
#define uLift U[0].w
#define uYaw U[1].x
#define uPitch U[1].y
#define uDist U[1].z
#define uShine U[1].w
#define uLight U[2].x
#define uPleatA U[2].y // a pleat's depth, of its length
#define uTaper U[2].z // the sheet spreads toward one end, then the other
#define PLACE(i) U[${STRIP} + 3 * (i)]     // top, bottom, half width at full level, open (0 a shut pack)
#define HEAVE(i) U[${STRIP + 1} + 3 * (i)] // phase, height, a bulge's height, the middle
#define COLOR(i) U[${STRIP + 2} + 3 * (i)] // the state's light; how many pleats
const float LENGTH = ${LENGTH.toFixed(3)};
const float DA = ${(SPAN / (SAMPLES - 1)).toFixed(6)};
vec3 uCamPos, uCamF, uCamR, uCamU, uKeyDir, uFillDir, uRimDir, uBackDir;
float uFocal, uPix;
const float THICK = 0.017;     // half thickness
const float CREASE_R = 0.006;  // crease softening
const float TWIST_RATE = 0.2;
const float WK = 1.55;         // spine wave number

// shading globals, filled by band() on the last call; gD the distance to the strip in this cell
float gD, gM, gU, gSide, gHw, gE, gStruck;
int gI;
// the edge sub-samples reuse the centre sample's shadow and occlusion (they vary slowly)
bool gSub = false;
float gSh = 0.6, gOcc = 0.8;

float sabs(float x, float r) { return sqrt(x * x + r * r) - r; }
vec2 swell(int i, int k) { vec4 v = U[${SWELL} + i * ${SAMPLES / 2} + (k >> 1)]; return (k & 1) == 0 ? v.xy : v.zw; }
float dense(float e, float open) { float x = 1.0 - open * (0.5 + 0.5 * e); return ${OPEN.toFixed(2)} + ${SHUT.toFixed(2)} * x * x; }

// A safe step along a ray. Each strip has its own cell across the sheet, so a point meets one strip.
float band(vec3 p) {
  float s = p.x, a = abs(s);
  float wv = WK * s - uPhi;
  vec2 c = vec2(0.06 - 0.02 * s * s + 0.09 * sin(1.15 * s + 0.2) + uLift + uSwing * 0.5 * sin(wv + 0.4),
                0.22 * sin(1.05 * s + 0.3) + uSwing * 0.7 * sin(wv));
  float th = uTwist + TWIST_RATE * s + 0.25 * uSwing * cos(wv);
  vec2 q = rot2(th) * (p.yz - c);
  float wide = 1.0 + uTaper * s;
  float yl = q.x / wide, zl = q.y;
  // far off the sheet no strip needs to be known
  float far = abs(zl) - 0.62;
  if (far > 0.12) { gD = far; return far; }
  int id = 0;
  for (int i = 0; i < ${STRIPS}; i++) { id = i; if (yl > PLACE(i).y) break; }
  vec4 place = PLACE(id), heave = HEAVE(id);
  float cell = min(place.x - yl, yl - place.y) * wide;
  // the swell here: its height, its slope, and the material used from the middle out to here
  float x = min(a, ${SPAN.toFixed(2)}) / DA;
  int k = min(int(x), ${SAMPLES - 2});
  float f = x - float(k);
  vec2 v0 = swell(id, k), v1 = swell(id, k + 1);
  float d0 = dense(v0.x, place.w), d1 = dense(v1.x, place.w);
  float dm = mix(d0, d1, f);
  float m = sign(s) * (v0.y + DA * (d0 * f + 0.5 * (d1 - d0) * f * f));
  float g = f * f * (3.0 - 2.0 * f);
  float e = mix(v0.x, v1.x, g) * place.w, slope = (v1.x - v0.x) * 6.0 * f * (1.0 - f) / DA * place.w;
  float y = yl - heave.w;
  float tall = place.z * (0.2 + 0.64 * e);
  y -= 0.3 * place.z * (0.45 + heave.y * 3.0) * place.w * sin(1.7 * s - 1.3 * heave.x);
  float hz = WK * 1.25 * s - heave.x;
  float roll = place.w * ((0.2 + 1.2 * heave.y) * sin(1.2 * s - 0.8 * heave.x) + 0.7 * (e - 0.35));
  zl -= heave.y * sin(hz) + heave.z * (e - 0.4) + y * roll;
  // constant facet length: squeezed pleats get deeper, opened ones flatter
  float P = 2.0 * LENGTH / COLOR(id).w, Pw = P / dm;
  float pa0 = uPleatA * P;
  float f2 = 0.25 * P * P + 4.0 * pa0 * pa0;
  float A = 0.5 * sqrt(max(f2 - 0.25 * Pw * Pw, 1e-5)) * (0.6 + 0.4 * place.w);
  // zigzag profile, folded into one facet: ridge (front peak) at u = 0, valley at |u| = 0.5
  float u = fract(m / P + 0.5) - 0.5;
  float hw = sabs(0.5 * Pw, CREASE_R);
  float s1 = sabs(u * Pw, CREASE_R);
  float s2 = hw - sabs(hw - s1, CREASE_R);
  vec2 pa = vec2(s2, zl - A), ba = vec2(hw, -2.0 * A);
  float h = sat(dot(pa, ba) / dot(ba, ba));
  float dist = length(pa - ba * h);
  gM = m; gU = s2 / hw; gSide = ba.x * pa.y - ba.y * pa.x; gHw = hw; gI = id; gE = e; gStruck = sat(-0.28 * slope - 0.1);
  float steep = 1.0 / sqrt(1.0 + pow(heave.z * slope, 2.0) + roll * roll);
  float d = dist * steep - THICK;
  d = max(d, (abs(y) - tall) * wide / sqrt(1.0 + pow(0.64 * place.z * slope, 2.0)));
  d = max(d, (abs(m) - LENGTH) / dm);
  gD = d;
  return min(d, 0.8 * cell + 0.02);
}
float solid(vec3 p) { band(p); return gD; }

vec3 calcNormal(vec3 p) {
  const vec2 k = vec2(1.0, -1.0);
  const float h = 0.0012;
  return normalize(k.xyy * solid(p + k.xyy * h) + k.yyx * solid(p + k.yyx * h) +
                   k.yxy * solid(p + k.yxy * h) + k.xxx * solid(p + k.xxx * h));
}

float softShadow(vec3 ro, vec3 rd) {
  float res = 1.0, t = 0.03;
  for (int i = 0; i < 32; i++) {
    float h = band(ro + rd * t);
    res = min(res, 6.0 * gD / t);
    t += clamp(h * 0.45, 0.01, 0.2);   // short steps: longer ones skip the thin sheet or draw contour lines
    if (res < 0.005 || t > 1.6) break;
  }
  res = sat(res);
  return res * res * (3.0 - 2.0 * res);
}

float calcAO(vec3 p, vec3 n) {
  float occ = 0.0, sca = 1.0;
  for (int i = 0; i < 5; i++) {
    float h = 0.012 + 0.03 * float(i);
    occ += (h - solid(p + n * h)) * sca;
    sca *= 0.72;
  }
  return sat(1.0 - 3.0 * occ);
}

vec2 boxHit(vec3 ro, vec3 rd, vec3 b) {
  vec3 inv = 1.0 / rd;
  vec3 n = inv * ro, k = abs(inv) * b;
  vec3 t1 = -n - k, t2 = -n + k;
  return vec2(max(max(t1.x, t1.y), t1.z), min(min(t2.x, t2.y), t2.z));
}

// One sample: colour of the ray through pixel position fc. aux = (near miss, material m, hit, 0).
vec3 render(vec2 fc, out vec4 aux) {
  vec2 uv = (fc - vec2(0.5, 0.45) * uRes) / min(uRes.x, uRes.y);
  vec3 ro = uCamPos;
  vec3 rd = normalize(uv.x * uCamR + uv.y * uCamU + uFocal * uCamF);
  aux = vec4(0.0);

  // background: a near-black stage with only a faint pool behind the form; the band is carved out
  // by its own rim and back light, not by a bright backdrop
  float r2 = dot(uv, uv);
  vec3 col = uFloor * (0.4 + 0.4 * exp(-r2 * 2.0));
  col += uWarm * 0.0009 * uLight / 3.9 * exp(-r2 * 3.0);
  vec3 bg = col;

  vec2 tb = boxHit(ro, rd, vec3(3.05, 1.8, 1.5));
  if (tb.x < tb.y && tb.y > 0.0) {
    float t = max(tb.x, 0.0);
    bool hit = false;
    float cone = 1e9;   // closest approach in pixels: a near miss is an edge pixel
    for (int i = 0; i < 120; i++) {
      float d = band(ro + rd * t);
      if (gD < 0.0005 * t) { hit = true; break; }
      cone = min(cone, gD / (t * uPix));
      t += d * 0.7;
      if (t > tb.y) break;
    }
    aux.x = (!hit && cone < 1.5) ? 1.0 : 0.0;
    if (hit) {
      vec3 p = ro + rd * t;
      vec3 n = calcNormal(p);
      band(p);
      float m = gM, uu = gU, side = step(0.0, gSide), hw = gHw, e = gE, struck = gStruck;
      vec4 tone = COLOR(gI);
      float open = PLACE(gI).w;
      // strips take turns: graphite in front, then bone
      float front = (gI & 1) == 0 ? 1.0 - side : side;
      aux.y = m; aux.z = 1.0;
      vec3 v = -rd;
      if (dot(n, v) < 0.0) n = -n;
      float ndv = max(dot(n, v), 0.0);

      // material: graphite on one face, warm bone on the other; a shut strip is dark
      vec3 alb = mix(uWarm * 0.40, vec3(0.062, 0.067, 0.078), front) * (0.45 + 0.55 * open);
      float shine = mix(uShine * 0.5, uShine, front);
      float f0 = mix(0.03, 0.045, front);

      vec3 L = uKeyDir;
      float ndl = max(dot(n, L), 0.0);
      float occ = gOcc, sh = gSh;
      if (!gSub) {
        occ = calcAO(p, n);
        sh = ndl > 0.0 ? softShadow(p + n * 0.02, L) : 0.0;
        gOcc = occ; gSh = sh;
      }
      sh *= step(0.0, ndl - 1e-4);
      vec3 hv = normalize(L + v);
      float ndh = max(dot(n, hv), 0.0);
      float fr = f0 + (1.0 - f0) * pow(1.0 - max(dot(v, hv), 0.0), 5.0);
      float spec = (shine + 8.0) / 25.13 * pow(ndh, shine) * fr;
      vec3 key = uWarm * uLight * (alb * ndl + spec * ndl) * sh;

      vec3 fill = mix(uWarm * 0.55, vec3(0.55, 0.7, 1.0) * 0.3, front) * (alb * max(dot(n, uFillDir), 0.0));
      float fres = pow(1.0 - ndv, 3.0);
      vec3 rim = uWarm * 1.2 * fres * sat(dot(n, uRimDir)) * (0.4 + 0.6 * occ);
      // cool steel back light from behind right: carves the dark edges out of the stage
      vec3 back = vec3(0.72, 0.8, 1.0) * 0.36 * pow(1.0 - ndv, 2.0) * sat(dot(n, uBackDir)) * (0.3 + 0.7 * occ);
      vec3 amb = (alb * 0.035 + 0.002) * occ;
      col = key + fill + rim + back + amb;
      // depth: the near end comes forward, the far end sinks into the stage
      float dep = sat((t - length(ro) + 1.4) / 3.0);
      col *= mix(1.12, 0.62, dep);
      col = mix(col, bg, 0.2 * dep);

      // LED light along the crease ridges facing the camera. The core is thinner than a pixel, so it
      // is widened to the pixel's footprint on the surface with its energy kept (no shimmer).
      float rr = mix(1.0 - uu, uu, side);         // 0 on the ridges facing out of this face
      float dw = rr * hw;
      float fs = t * uPix / max(ndv, 0.3);
      float rw2 = 0.004 * 0.004 + 0.12 * fs * fs;
      float ridge = exp(-dw * dw / rw2) * 0.004 * inversesqrt(rw2);
      float halo = exp(-dw * dw / (0.03 * 0.03));
      float facing = 0.35 + 0.65 * sat(dot(n, v));
      float spill = exp(-dw / 0.02) * (1.0 - ridge);
      float near = mix(1.0, 0.65, dep);
      // the swell carries the light, and its front, the blow itself, burns white in the creases
      float glow = (0.06 + 1.3 * e * e * e + 2.0 * struck) * open;
      col += tone.rgb * facing * near * (glow * ridge * 2.1 + glow * halo * 0.02 * occ);
      col += tone.rgb * (alb * 0.25 + 0.004) * glow * spill * occ * near;
      col += tone.rgb * glow * near * occ * (0.002 + 0.035 * alb) * (0.4 + 0.6 * facing);
      col += uWarm * ridge * facing * near * 0.5 * max(glow - 0.5, 0.0);
      col += uWarm * (0.02 + 0.3 * alb) * struck * open * near * occ * facing;
    }
  }
  return col;
}

/** The camera circles the band and the lights ride with it; an upright window turns the band upright. */
void aim() {
  float aspect = uRes.x / uRes.y, cp = cos(uPitch), sp = sin(uPitch);
  float roll = sat((1.0 - aspect) / 0.2) * PI * 0.5 - 0.06;
  float fit = max(6.9 / max(aspect, 1.0 / aspect), 3.55);
  uCamPos = uDist * vec3(sin(uYaw) * cp, sp, cos(uYaw) * cp);
  uCamF = -normalize(uCamPos);
  vec3 r = normalize(cross(uCamF, vec3(0, 1, 0))), up = cross(r, uCamF);
  uCamR = r * cos(roll) + up * sin(roll);
  uCamU = up * cos(roll) - r * sin(roll);
  mat3 cam = mat3(uCamR, uCamU, -uCamF);
  uKeyDir = cam * normalize(vec3(-0.78, 0.5, 0.38));
  uFillDir = cam * normalize(vec3(0.85, -0.05, 0.3));
  uRimDir = cam * normalize(vec3(0.3, 0.5, -0.85));
  uBackDir = cam * normalize(vec3(0.8, -0.25, -0.55));
  uFocal = uDist / fit;
  uPix = fit / (min(uRes.x, uRes.y) * 6.2);
}

void main() {
  aim();
  vec4 aux;
  vec3 col = render(gl_FragCoord.xy, aux);
  // edge detect on the 2x2 quad: tonemapped luma, coverage, pleat density, near misses
  vec3 tm = 1.0 - exp(-col);
  float l = sqrt(dot(tm, vec3(0.3, 0.59, 0.11)));
  float gLum = abs(dFdx(l)) + abs(dFdy(l));
  float gh = abs(dFdx(aux.z)) + abs(dFdy(aux.z));
  float gp = (abs(dFdx(aux.y)) + abs(dFdy(aux.y))) * 40.0 / (2.0 * LENGTH);
  // silhouettes, near misses and dense pleats get three more samples (rotated grid); a contrast
  // edge inside the band (LED lines, facet light) gets two. One loop, so a SIMD quad pays its max.
  bool edge = aux.x > 0.5 || gh > 0.0 || gp > 0.45;
  int ns = edge ? 3 : (gLum > 0.1 ? 2 : 0);
  if (ns > 0) {
    vec4 a2;
    gSub = true;
    for (int i = 0; i < 3; i++) {
      if (i >= ns) break;
      vec2 off = edge ? (i == 0 ? vec2(0.406, 0.109) : i == 1 ? vec2(-0.297, 0.297) : vec2(-0.109, -0.406))
                      : (i == 0 ? vec2(0.25, -0.36) : vec2(-0.25, 0.36));
      col += render(gl_FragCoord.xy + off, a2);
    }
    col /= float(ns + 1);
  }
  o = vec4(col, 1.0);
}`;

const dense = (e: number, open: number): number => OPEN + SHUT * (1 - open * (0.5 + 0.5 * e)) ** 2;

function create(): (s: Sound, u: Float32Array, rgb: Float32Array) => void {
  const swing = spring(0.7, 0.8);
  const turn = spring(0.15, 1);
  const pitch = spring(0.2, 1);
  const tall = spring(0.6, 1, 1);
  const strips = Array.from({ length: STRIPS }, () => ({ share: spring(0.7, 0.9), open: spring(1.3, 0.75), heave: spring(1.2, 0.8), phase: 0.5, swell: 0.5, grain: 0.5 }));
  for (const strip of strips) strip.phase = strip.swell = 0;
  /** The levels of the last frames and when they were heard, newest at `head`. */
  const past = new Float32Array(STRIPS * PAST);
  const at = new Float64Array(PAST).fill(-1e9);
  let head = 0;

  return (s, u, rgb) => {
    const { dt, t } = s;
    const breath = 0.5 + 0.5 * Math.sin((t * Math.PI * 2) / 6.5);
    head = (head + 1) % PAST;
    at[head] = t;

    let lanes = 0;
    for (let i = 0; i < LANES; i++) lanes += voice.there[i];
    // With no loop the sheet is the live input's, and at rest it breathes, half shut.
    const alone = lanes === 0;
    let shares = 1e-6;
    let low = 0;
    for (let i = 0; i < STRIPS; i++) {
      const it = strips[i];
      const there = i === LIVE && alone ? 1 : voice.there[i];
      shares += Math.max(0, it.share.step(there, dt));
      const idle = i === LIVE && alone ? 0.45 + 0.1 * breath : 0;
      it.open.step(Math.max(idle, voice.open[i]), dt);
      // A swell rises over a pleat or two.
      const e = voice.shape[i];
      it.grain += (voice.low[i] - it.grain) * (1 - Math.exp(-dt / (it.share.x < 0.3 ? 0.1 : 3)));
      it.swell += (e - it.swell) * (1 - Math.exp(-dt / (e > it.swell ? 0.028 : 0.07)));
      past[i * PAST + head] = it.swell;
      low = Math.max(low, voice.low[i] * voice.level[i]);
      lanes += i === LIVE ? voice.there[i] : 0;
    }

    u[0] = (u[0] + (dt * Math.PI) / (4 * s.beat)) % (Math.PI * 200);
    u[1] = 0.03 + 0.13 * Math.max(0, swing.step(s.energy, dt));
    const loop = Math.PI * 2 * s.phase;
    u[2] = 0.12 * Math.sin(loop);
    u[3] = 0.03 * s.silence * (breath - 0.5);
    u[4] = turn.step(0.26 * Math.sin(loop) + 0.1 * Math.sin(t * 0.05), dt);
    u[5] = pitch.step(0.24 + 0.05 * Math.sin(2 * loop + 0.7), dt);
    u[6] = 6.2;
    u[7] = 16 + 48 * s.bright;
    u[8] = 3.9;
    u[9] = 0.5;
    u[10] = 0.05 * Math.sin(loop + 0.6);

    const half = tall.step(Math.min(1.45, 1 + 0.1 * lanes), dt);
    let from = half;
    let first = LIVE;
    let last = 0;
    for (let i = 0; i < STRIPS; i++) {
      const it = strips[i];
      const share = (Math.max(0, it.share.x) / shares) * 2 * half;
      const open = Math.min(1, Math.max(0, it.open.x));
      const g = 4 * (STRIP + 3 * i);
      if (share > 0.01) {
        last = i;
        first = Math.min(first, i);
      }
      u[g] = from;
      u[g + 1] = from - share;
      u[g + 2] = 0.5 * share;
      u[g + 3] = open;
      it.phase = (it.phase + dt * (1.2 + 0.35 * i)) % (Math.PI * 200);
      u[g + 4] = it.phase + i * 1.9;
      const deep = voice.low[i] * voice.level[i];
      u[g + 5] = 0.26 * open * it.heave.step(deep, dt);
      u[g + 6] = 0.3 * open;
      u[g + 7] = from - share / 2;
      const kind = i < LANES ? feed.kind[i] : 'live';
      const c = kind === 'live' ? INPUT : kind === 'rec' ? REC : kind === 'dub' ? DUB : PLAY;
      for (let k = 0; k < 3; k++) u[g + 8 + k] += (rgb[c + k] - u[g + 8 + k]) * (1 - Math.exp(-dt / 0.1));
      // Long waves fold coarse and heavy, short ones fine.
      u[g + 11] = 64 - 42 * Math.min(1, Math.max(0, (it.grain - 0.08) / 0.5));
      from -= share;

      // The swell: what sounded `k` steps' way ago, and the material it has taken from the middle out.
      let j = head;
      let sum = 0;
      let before = 0;
      for (let k = 0; k < SAMPLES; k++) {
        const when = t - (k * SPAN) / (SAMPLES - 1) / SPEED;
        let next = (j + PAST - 1) % PAST;
        while (at[next] > when && next !== head) {
          j = next;
          next = (j + PAST - 1) % PAST;
        }
        const gap = at[j] - at[next];
        const f = next === head || gap <= 0 || gap > 1 ? 0 : Math.min(1, Math.max(0, (at[j] - when) / gap));
        const e = past[i * PAST + j] * (1 - f) + past[i * PAST + next] * f;
        const d = dense(e, open);
        if (k > 0) sum += ((before + d) / 2) * (SPAN / (SAMPLES - 1));
        before = d;
        u[4 * SWELL + 2 * (i * SAMPLES + k)] = e;
        u[4 * SWELL + 2 * (i * SAMPLES + k) + 1] = sum;
      }
    }
    // The outermost strips' cells have no end, and a strip without a place has none.
    for (let i = 0; i < first; i++) u[4 * (STRIP + 3 * i) + 1] = 99;
    u[4 * (STRIP + 3 * first)] = 99;
    u[4 * (STRIP + 3 * last) + 1] = -99;
  };
}

export const fold = picture({ id: 'fold', name: 'FOLD', frag: FRAG, size: SIZE, share: 0.78, create });
