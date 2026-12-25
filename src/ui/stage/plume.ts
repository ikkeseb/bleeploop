import { picture } from './picture';
import { spring, type Sound } from './stage-sound';

/**
 * PLUME: smooth vortex rings of ink in a dark tank, each trailing thin filaments back toward the source, over a
 * fine thread that rises from it. A kick launches a ring, the bass is its size and speed, a note sends sparks up
 * the filaments, the pad is the silk veil that drifts above, the lead makes the ring cores glow.
 *
 * The ink is analytic (gaussian tubes and sheets, one slow warp), so a march guided by distance samples it finely
 * near every edge. One strong light behind it: edges and veils glow, dense cores go dark.
 */
const RINGS = 8;
const SPARKS = 4;
const SRC_Y = -1.75; // the ink's source
const VEIL_Y = -0.05;
const LEAN = 0.22; // every ring leans away from the camera, so its hollow stays open to the view
const BUOYANCY = 0.22; // units/s: spent rings keep rising
const GLOW_DECAY = 0.32; // s, a ring cools from its kick
const SPARK_LIFE = 0.45; // s, a spark's run up the filaments
// Where each group starts in `u`, in floats.
const BOX = 8;
const SPARK = 16;
const CENTRE = SPARK + 4 * SPARKS;
const AXIS = CENTRE + 4 * RINGS;
const INK = AXIS + 4 * RINGS;
const WAKE = INK + 4 * RINGS;

const FRAG = `#define uT U[0].x
#define uThr U[0].y
#define uTwist U[0].z
#define uVeil U[0].w
#define uVeilR U[1].x
#define uLead U[1].y
#define uYaw U[1].z
#define uElev U[1].w
#define uBoxMin U[2].xyz
#define uBoxMax U[3].xyz
#define uSp(i) U[${SPARK / 4} + (i)]   // a note's spark: amount, position along the strands (1 = source end, 0 = ring), seed
#define uRC(i) U[${CENTRE / 4} + (i)]  // a ring: centre.xyz, major radius
#define uRA(i) U[${AXIS / 4} + (i)]  // axis.xyz, core radius
#define uRP(i) U[${INK / 4} + (i)]  // density, age 0..1, -, core glow
#define uRW(i) U[${WAKE / 4} + (i)]  // wake length, wake density, seed, core wave amplitude
uniform sampler3D uNoise;
vec3 uCamPos, uLight, uRim, uCoreC, uSparkC;
mat3 uCamRot;

const vec3 SRC = vec3(0.0, ${SRC_Y.toFixed(3)}, 0.0);
const vec3 VEIL_C = vec3(0.0, ${VEIL_Y.toFixed(3)}, 0.0);
const vec3 ALBEDO = vec3(0.98, 0.98, 1.0);         // neutral ink: the warmth comes from the light
const vec3 RIM_C = vec3(0.30, 0.46, 0.80);         // cool rim
const vec3 AMB = vec3(0.003, 0.0034, 0.0045);      // very dim fill
const float NW = 6.0;                              // filaments in a ring's wake
const float STEP_K = 1.4;                          // fine step near ink (1 = about half a filament's width)

vec4 N4(vec3 p) { return texture(uNoise, p * 0.0625) * 2.0 - 1.0; }

float gStep;            // set by density(): the step the ink around p asks for (distance-guided)
vec3 gRd;               // the view ray direction
vec3 gW; bool gWset;    // the curl warp at the sample, shared by every ring and wake

// one coherent, slow, large-scale curl shared by every ring and filament at a sample
vec3 warpAt(vec3 p) { return N4(p * 0.42 + vec3(0.0, -uT * 0.08, 0.0)).xyz; }

// sparks on one strand: s runs along it (1 = source end), sel picks a few strands per spark
float sparkAt(float s, float sel) {
  float e = 0.0;
  for (int j = 0; j < ${SPARKS}; j++) {
    vec4 k = uSp(j);
    if (k.x <= 0.0) continue;
    if (hash11(sel * 13.37 + k.z) > 0.3) continue;
    float x = (s - k.y) / 0.06;
    e += k.x * exp(-x * x);
  }
  return e;
}

// the thread: three fine strands winding up a wandering spine from the source
vec2 threads(vec3 p) {
  if (uThr < 0.003) return vec2(0.0);
  float y = p.y - SRC.y;
  vec2 xz = p.xz - vec2(sin(y * 1.3 - uT * 0.37), cos(y * 0.9 - uT * 0.29)) * 0.12 * y;
  float dReg = max(length(xz) - 0.09 - 0.07 * y, max(-y - 0.05, y - 1.75));
  if (dReg > 0.0) { gStep = min(gStep, max(dReg, 0.012)); return vec2(0.0); }
  float rs = 0.012 + 0.045 * y, tw = 0.0095 + 0.006 * y;
  float d = 1e3, kk = 0.0;
  for (int k = 0; k < 3; k++) {
    float a = float(k) * TAU / 3.0 + y * 2.6 - uTwist;
    float dk = length(xz - rs * vec2(cos(a), sin(a)));
    if (dk < d) { d = dk; kk = float(k); }
  }
  gStep = min(gStep, max(0.55 * (d - 2.2 * tw), tw * 0.45 * STEP_K));
  float fade = smoothstep(-0.05, 0.3, y) * (1.0 - smoothstep(0.5, 1.7, y)) * uThr;
  float g = exp(-d * d / (tw * tw)) * fade;
  float gs = exp(-d * d / (tw * tw * 1.8)) * fade;   // a spark glows a little wider than its strand
  return vec2(g * 1.3, gs * sparkAt(1.0 - y / 1.6, kk + 50.0));
}

// the veil: one wide, very thin sheet of ink drifting above, draped in long slow folds. Face-on it is
// barely there; where a fold turns edge-on to the eye it draws a fine bright line (silk, never fog)
float veil(vec3 p) {
  if (uVeil < 0.004) return 0.0;
  vec3 q = p - VEIL_C;
  q.xz = rot2(0.6 + uT * 0.02) * q.xz;
  vec3 ax = vec3(1.9, 0.7, 1.3) * uVeilR;
  vec3 c = q / ax;
  float r2 = dot(c, c);
  if (r2 > 1.0) { gStep = min(gStep, max((sqrt(r2) - 1.0) * 0.55 * ax.y, 0.015)); return 0.0; }
  // slow large-scale undulation (analytic: no texture fetch in the widest region)
  vec3 w = vec3(sin(q.x * 0.9 + q.z * 0.5 + uT * 0.05), sin(q.z * 0.8 - q.x * 0.4 - uT * 0.04 + 1.7), sin(q.x * 1.7 - q.z * 1.3 + uT * 0.06));
  // two families of folds; their slope gives the sheet's normal analytically
  float bz = 1.3 * q.z + uT * 0.09;
  float fx = q.x * 5.5 + 2.2 * sin(bz) + 2.5 * w.y - uT * 0.35;
  float fz = q.z * 4.0 - 1.5 * sin(q.x * 1.1 - uT * 0.07) + uT * 0.21;
  float A1 = 0.12, A2 = 0.065;   // fold size does not shrink with the veil: a small veil stays crisp silk
  float s = q.y - A1 * sin(fx) - A2 * sin(fz) - 0.16 * w.x * uVeilR + 0.15 * c.x * c.x;   // the drape sags at its ends
  float th = 0.013;
  gStep = min(gStep, max(0.4 * (abs(s) - 2.5 * th), th * 0.4 / max(abs(gRd.y), 0.35)));   // a near-level sheet is crossed obliquely; longer steps draw contour lines where it faces the camera
  if (abs(s) > 3.0 * th) return 0.0;
  vec3 n = normalize(vec3(-A1 * cos(fx) * 5.5, 1.0, -A1 * cos(fx) * 2.86 * cos(bz) - A2 * cos(fz) * 4.0));
  vec3 rq = gRd;
  rq.xz = rot2(0.6 + uT * 0.02) * rq.xz;
  float edge = 1.0 - abs(dot(n, rq));   // 1 where a fold turns edge-on to the eye
  float env = sat(1.0 - r2 - 0.25 * w.z);
  return exp(-s * s / (th * th)) * env * env * (0.1 + 4.0 * edge * edge * edge) * uVeil;
}

// x: density, y: core emission (sound colour), z: spark emission, w: optical depth of the ring cores toward the key
vec4 density(vec3 p) {
  vec4 acc = vec4(0.0);
  vec2 th = threads(p);
  acc.x += th.x; acc.z += th.y;
  acc.x += veil(p);
  for (int i = 0; i < ${RINGS}; i++) {
    vec4 P = uRP(i);
    if (P.x <= 0.0) continue;
    vec4 C = uRC(i), A = uRA(i), W = uRW(i);
    float R = C.w, r = A.w, age = P.y;
    vec3 q = p - C.xyz;
    float h = dot(q, A.xyz);
    float rl0 = length(q - h * A.xyz);
    float halo = r * 1.7 + 0.01;                 // the core's skin, where the march turns fine
    float wamp = 0.02 + 0.09 * age;              // curl of the ring
    float wwamp = 0.05 + 0.22 * (0.4 + age);     // curl at the far end of the wake
    float dT = length(vec2(rl0 - R, h)) - (halo + wamp + W.w + 0.01);
    float dW = W.y > 0.0 ? max(rl0 - R - wwamp - 0.04, max(h - 0.05, -W.x - wwamp - h)) : 1e3;
    float dReg = min(dT, dW);
    if (dReg > 0.0) { gStep = min(gStep, max(dReg, 0.012)); continue; }
    if (!gWset) { gW = warpAt(p); gWset = true; }
    vec3 E = normalize(cross(A.xyz, abs(A.y) < 0.9 ? vec3(0.0, 1.0, 0.0) : vec3(1.0, 0.0, 0.0)));
    vec3 V = cross(A.xyz, E);
    if (dT <= 0.0) {
      vec3 qc = q + gW * wamp;
      float hc = dot(qc, A.xyz);
      vec3 rv = qc - hc * A.xyz;
      float th = atan(dot(rv, V), dot(rv, E));
      // Widnall waves: as the ring ages its core wobbles in and out of plane in a few smooth lobes
      float ph = th * (5.0 + floor(fract(W.z * 0.37) * 3.0)) + W.z;
      float dr = length(rv) - R - 0.5 * W.w * sin(ph);
      float hh = hc - W.w * cos(ph);
      float dc = length(vec2(dr, hh));
      gStep = min(gStep, clamp(0.5 * (dc - halo), max(r * 0.38, 0.006) * STEP_K, 0.03));
      float x = dc * dc / (r * r);
      float core = exp(-x * (0.45 + 0.55 * x));   // a crisp tube with a soft skin, not a gaussian blur
      float conc = 1.0 - 0.45 * sat(age * 1.6) * (0.5 + 0.5 * cos(ph + 1.3));   // ink gathers into smooth arcs
      float cd = (1.45 - 1.1 * age) * conc;   // aged rings thin into translucent loops
      float d = core * cd;
      // the key behind the ring: its core shades its own front (two analytic samples toward the light)
      vec3 rad = rv / max(length(rv), 1e-4);
      vec2 lc = vec2(dot(uLight, rad), dot(uLight, A.xyz)) * r;
      vec2 s1 = vec2(dr, hh) + lc * 0.9, s2 = vec2(dr, hh) + lc * 2.2;
      acc.w += (exp(-dot(s1, s1) / (r * r)) + exp(-dot(s2, s2) / (r * r))) * cd * r * 0.9 * P.x;
      acc.x += d * P.x;
      acc.y += core * core * conc * P.x * P.w;
    }
    if (dW <= 0.0 && h < 0.04) {
      // the wake: a few thin filaments drawn from the source into the ring, winding as they go
      float sw = sat(-h / max(W.x, 1e-3));
      vec3 qw = q + gW * (wamp + 0.2 * sw * (0.4 + age));
      float hw = dot(qw, A.xyz);
      vec3 rv = qw - hw * A.xyz;
      float rl = length(rv);
      float th = atan(dot(rv, V), dot(rv, E));
      float Rw = R * mix(0.8, 0.16, pow(sw, 0.6));
      float m = TAU / NW;
      float a = th - W.z - (1.6 + fract(W.z) * 0.8) * sw;
      float kf = floor(a / m + 0.5);
      float da = a - kf * m;
      kf = mod(kf, NW);
      float tw = 0.0095 + 0.012 * sw + 0.01 * age;
      float d = length(vec2(rl - Rw, max(rl, 0.5 * Rw) * da));
      gStep = min(gStep, max(0.5 * (d - 2.2 * tw), tw * 0.45 * STEP_K));
      float g = exp(-d * d / (tw * tw)) * pow(1.0 - sw, 1.3) * smoothstep(0.04, -0.03, h);
      acc.x += g * (0.5 + 0.5 * hash11(kf + W.z * 7.0)) * W.y;
      float gs = exp(-d * d / (tw * tw * 1.8)) * pow(1.0 - sw, 1.3);
      acc.z += gs * sat(W.y * 4.0) * sparkAt(sw, kf + W.z * 3.0);
    }
  }
  return acc;
}

float hg(float c, float g) { float g2 = g * g; return (1.0 - g2) / (4.0 * PI * pow(1.0 + g2 - 2.0 * g * c, 1.5)); }

/** The camera circles the rings a little below them, looking up into their hollows; the lights ride with it. */
void aim() {
  vec3 dir = vec3(sin(uYaw) * cos(uElev), sin(uElev), cos(uYaw) * cos(uElev));
  uCamPos = vec3(0.0, -0.75, 0.0) + 4.7 * dir;
  vec3 r = normalize(cross(-dir, vec3(0.0, 1.0, 0.0)));
  uCamRot = mat3(r, cross(r, -dir), dir);
  // key: behind the form, above and a little left; rim: the other side, low and behind
  uLight = normalize(-0.55 * r - 0.9 * dir + vec3(0.0, 0.28, 0.0));
  uRim = normalize(vec3(0.85 * r.x - 0.5 * dir.x, -0.15, 0.85 * r.z - 0.5 * dir.z));
  // the cores in the sound colour, fuller with the lead; the sparks a pale tint of it
  float lum = dot(uAccent, vec3(0.2126, 0.7152, 0.0722));
  uCoreC = mix(vec3(lum), uAccent, 0.55 + 0.45 * min(1.0, uLead));
  uSparkC = 0.45 * uAccent + 0.88 * lum;
}

void main() {
  aim();
  vec2 px = gl_FragCoord.xy;
  vec2 uv = (px - 0.5 * uRes) / min(uRes.x, uRes.y) * 2.0;
  vec3 rd = uCamRot * normalize(vec3(uv, -2.8));
  vec3 ro = uCamPos;
  gRd = rd;
  // the tank: near-black, a faint pool of the floor colour behind the form
  vec2 bc = uv - vec2(0.0, -0.1);
  vec3 bg = uFloor * (0.4 + 0.42 * exp(-dot(bc, bc) * 0.75));

  vec3 inv = 1.0 / rd;
  vec3 ta = (uBoxMin - ro) * inv, tb = (uBoxMax - ro) * inv;
  vec3 t1 = min(ta, tb), t2 = max(ta, tb);
  float tn = max(max(max(t1.x, t1.y), t1.z), 0.0), tf = min(min(t2.x, t2.y), t2.z);
  if (tf <= tn) { o = vec4(bg, 1.0); return; }

  // distance-guided march: long strides through empty water, fine steps at every edge
  float dtFar = max((tf - tn) / 16.0, 0.08);   // the region distances are conservative: this only caps a stride
  float t = tn + ign(px) * 0.012 * STEP_K;   // IGN start offset: a fine pattern the upsample tap averages away
  vec3 T = vec3(1.0), L = vec3(0.0);
  vec3 KEY_C = mix(uWarm, vec3(0.9, 0.94, 1.0), 0.4);   // the stage's warm key, cooled toward silver ink
  float ph = hg(dot(rd, uLight), 0.72);
  float phR = hg(dot(rd, uRim), 0.45);
  for (int i = 0; i < 110; i++) {
    if (t > tf) break;
    vec3 p = ro + rd * t;
    gStep = 1e3; gWset = false;
    vec4 de = density(p);
    float st = min(gStep, dtFar);
    if (de.x > 0.002) {
      float Tl = exp(-de.w * 48.0 - de.x * 0.8);   // the cores' shadow toward the key, plus a little local density
      float Tr = exp(-de.x * 3.0);   // cheap rim: only thin ink catches it
      float a = exp(-de.x * 16.0 * st);
      float alb = mix(0.9, 0.07, smoothstep(0.06, 0.7, de.x));
      vec3 lit = (KEY_C * 5.0 * ph * Tl + RIM_C * 2.6 * phR * Tr + AMB) * ALBEDO * alb;
      L += T * (lit * (1.0 - a) + (uCoreC * de.y + uSparkC * de.z) * st);
      T *= a;
      if (T.g < 0.02) break;
    } else if (de.z > 0.0) {
      L += T * uSparkC * de.z * st;
    }
    t += st;
  }
  o = vec4(bg * T + L, 1.0);
}`;

/** Seeded (mulberry32): the noise is the same on every machine. */
function rng(a: number): () => number {
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = Math.imul(a ^ (a >>> 15), a | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

const N = 64; // voxels a side
/** Tiling gradient noise, 4 independent channels, 16 lattice cells over 64 voxels: one fetch is 4 noises.
 * Made once (some 70 ms) and kept: every opening uses the same bytes. */
function makeNoise(): Uint8Array {
  const C = 16;
  const V = N / C;
  const r = rng(0x9e3779b9);
  const data = new Uint8Array(N * N * N * 4);
  const g = new Float32Array(C * C * C * 3);
  const fade = (f: number): number => f * f * f * (f * (f * 6 - 15) + 10);
  for (let ch = 0; ch < 4; ch++) {
    for (let i = 0; i < g.length; i += 3) {
      let x, y, z, l;
      do {
        x = r() * 2 - 1;
        y = r() * 2 - 1;
        z = r() * 2 - 1;
        l = x * x + y * y + z * z;
      } while (l > 1 || l < 0.01);
      l = Math.sqrt(l);
      g[i] = x / l;
      g[i + 1] = y / l;
      g[i + 2] = z / l;
    }
    for (let i = 0; i < N * N * N; i++) {
      const x = (i % N) / V;
      const y = (((i / N) | 0) % N) / V;
      const z = ((i / (N * N)) | 0) / V;
      let v = 0;
      for (let c = 0; c < 8; c++) {
        const cx = (x | 0) + (c & 1);
        const cy = (y | 0) + ((c >> 1) & 1);
        const cz = (z | 0) + (c >> 2);
        const at = (((cz % C) * C + (cy % C)) * C + (cx % C)) * 3;
        const dot = g[at] * (x - cx) + g[at + 1] * (y - cy) + g[at + 2] * (z - cz);
        v += dot * fade(1 - Math.abs(x - cx)) * fade(1 - Math.abs(y - cy)) * fade(1 - Math.abs(z - cz));
      }
      data[i * 4 + ch] = Math.max(0, Math.min(255, Math.round(127.5 + v * 160)));
    }
  }
  return data;
}

let bytes: Uint8Array | null = null;
function noise(gl: WebGL2RenderingContext): WebGLTexture {
  bytes ??= makeNoise();
  const tex = gl.createTexture();
  gl.bindTexture(gl.TEXTURE_3D, tex);
  gl.texImage3D(gl.TEXTURE_3D, 0, gl.RGBA8, N, N, N, 0, gl.RGBA, gl.UNSIGNED_BYTE, bytes); // it repeats by default
  gl.texParameteri(gl.TEXTURE_3D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
  return tex;
}

function smooth(a: number, b: number, x: number): number {
  const t = Math.min(1, Math.max(0, (x - a) / (b - a)));
  return t * t * (3 - 2 * t);
}

/** Widen the marched box to hold a form at x, y, z that reaches `side` across and `up` in height. */
function grow(u: Float32Array, x: number, y: number, z: number, side: number, up: number): void {
  u[BOX] = Math.min(u[BOX], x - side);
  u[BOX + 1] = Math.min(u[BOX + 1], y - up);
  u[BOX + 2] = Math.min(u[BOX + 2], z - side);
  u[BOX + 4] = Math.max(u[BOX + 4], x + side);
  u[BOX + 5] = Math.max(u[BOX + 5], y + up);
  u[BOX + 6] = Math.max(u[BOX + 6], z + side);
}

function create(): (s: Sound, u: Float32Array) => void {
  const rand = rng(31337);
  const thread = spring(0.8, 1);
  const pad = spring(1, 1);
  const lead = spring(2.5, 1);
  // A ring's own numbers; its place, axis and seed live in `u`.
  const field = (): Float32Array => new Float32Array(RINGS);
  const age = field().fill(99);
  const life = field();
  const blow = field();
  const speed = field();
  const push = field();
  const flash = field();
  const radius = field();
  const wobble = field();
  const travel = field();
  const sparkAge = new Float32Array(SPARKS).fill(99);
  const sparkAmp = new Float32Array(SPARKS);
  const m = { bass: 0.5, still: -0.5 };
  m.bass = 0;
  let ring = 0;
  let spark = 0;

  /** A ring at the source. New ones come at least 0.45 s apart, so the slot eight launches back is spent. */
  function launch(s: Sound, u: Float32Array): void {
    ring = (ring + 1) % RINGS;
    const at = 4 * ring;
    const k = s.kickNow;
    const bass = Math.min(1, m.bass);
    const phi = s.phase * Math.PI * 2 + rand() - 0.5;
    const camX = Math.sin(u[6]);
    const camZ = Math.cos(u[6]);
    // A ring that leaned toward the camera would turn edge-on: lean those less.
    const tilt = 0.4 * (0.75 + 0.5 * rand()) * (0.6 - 0.4 * (Math.cos(phi) * camX + Math.sin(phi) * camZ));
    const x = Math.sin(tilt) * Math.cos(phi) - LEAN * camX;
    const y = Math.cos(tilt);
    const z = Math.sin(tilt) * Math.sin(phi) - LEAN * camZ;
    const l = Math.sqrt(x * x + y * y + z * z);
    u[AXIS + at] = x / l;
    u[AXIS + at + 1] = y / l;
    u[AXIS + at + 2] = z / l;
    u[CENTRE + at] = u[CENTRE + at + 2] = 0;
    u[CENTRE + at + 1] = SRC_Y + 0.1;
    u[WAKE + at + 2] = rand() * 37;
    wobble[ring] = 0.045 + 0.04 * rand();
    age[ring] = push[ring] = flash[ring] = travel[ring] = 0;
    blow[ring] = k;
    life[ring] = 3 * (0.75 + 0.25 * k);
    speed[ring] = 0.45 + 0.55 * bass + 0.15 * k;
    radius[ring] = 0.16 + 0.2 * bass + 0.03 * k;
  }

  return (s, u) => {
    const { dt, t, part } = s;
    m.bass = Math.max(part[1], m.bass * Math.exp(-dt / 0.6));
    const glow = Math.max(0, Math.min(1.2, lead.step(part[4], dt)));
    const p = Math.max(0, pad.step(part[3], dt));

    if (s.kickNow > 0) {
      if (age[ring] < 0.45) {
        // A kick right after one fires the same ring again: a flash and a push.
        push[ring] += 0.6 * s.kickNow;
        flash[ring] = Math.max(flash[ring], s.kickNow);
        blow[ring] = Math.max(blow[ring], s.kickNow);
      } else launch(s, u);
    }
    if (s.noteNow > 0) {
      sparkAge[spark] = 0;
      sparkAmp[spark] = s.noteNow;
      u[SPARK + 4 * spark + 2] = rand() * 91;
      spark = (spark + 1) % SPARKS;
    }
    for (let i = 0; i < SPARKS; i++) {
      const a = (sparkAge[i] += dt);
      u[SPARK + 4 * i] = a < SPARK_LIFE ? 300 * sparkAmp[i] * Math.exp(-a / 0.22) * Math.min(1, a / 0.02 + 0.4) : 0;
      u[SPARK + 4 * i + 1] = 0.62 - 0.72 * smooth(0, SPARK_LIFE, a); // all strands meet at the source: start above it
    }

    u[0] = t;
    u[1] = Math.max(0, thread.step(Math.min(1, 1.3 * s.level) * (1 - s.silence), dt));
    u[2] += dt * (0.2 + part[1]);
    // The veil is the pad's, and a faint one in silence. Its folds stay bright when thin, so it shrinks too.
    const still = Math.max(s.silence, 1 - 4 * s.level); // near nothing counts too, or the tank would stand empty
    if (m.still < 0) m.still = still;
    m.still += (still - m.still) * (1 - Math.exp(-dt / (still > m.still ? 3.5 : 0.25)));
    const v = Math.max(Math.min(1, p * 1.25), 0.45 * m.still);
    u[3] = 0.16 * v * (0.4 + 0.6 * v);
    u[4] = 0.3 + 0.75 * v;
    u[5] = glow;
    u[6] = t * 0.05 + 0.35 * Math.sin(t * 0.031);
    u[7] = -0.25 + 0.05 * Math.sin(t * 0.043);

    u.fill(1e9, BOX, BOX + 3);
    u.fill(-1e9, BOX + 4, BOX + 7);
    for (let i = 0; i < RINGS; i++) {
      const at = 4 * i;
      const a = (age[i] += dt);
      if (a > life[i]) {
        u[INK + at] = 0;
        continue;
      }
      push[i] *= Math.exp(-dt / 0.6);
      flash[i] *= Math.exp(-dt / GLOW_DECAY);
      const v = speed[i] * Math.exp(-a / 1.5) + push[i];
      const ax = u[AXIS + at];
      const ay = u[AXIS + at + 1];
      const az = u[AXIS + at + 2];
      const x = (u[CENTRE + at] += ax * v * dt);
      const y = (u[CENTRE + at + 1] += (ay * v + BUOYANCY) * dt);
      const z = (u[CENTRE + at + 2] += az * v * dt);
      travel[i] += (v + BUOYANCY * ay) * dt;
      const old = a / life[i];
      const fade = Math.min(1, a / 0.04) * (1 - smooth(0.35, 1, old));
      const R = radius[i] * (1 + 0.75 * (1 - Math.exp(-a / 0.8)) + 0.05 * a);
      const core = Math.min(R * 0.085, 0.034) + 0.007 * a; // a crisp tube as the ring widens
      const wave = R * wobble[i] * smooth(0.12, 0.8, old);
      const wake = Math.min(1.5, travel[i]);
      u[CENTRE + at + 3] = R;
      u[AXIS + at + 3] = core;
      u[INK + at] = (0.35 + 0.9 * blow[i]) * fade;
      u[INK + at + 1] = old;
      // The cores flash on the kick and keep glowing while the lead plays.
      u[INK + at + 3] = fade * (9 * (blow[i] * Math.exp(-a / GLOW_DECAY) + flash[i]) + 11 * glow * Math.exp(-a / 1.5));
      u[WAKE + at] = wake;
      u[WAKE + at + 1] = (0.35 + 0.5 * blow[i]) * fade * Math.exp(-a / 1.4);
      u[WAKE + at + 3] = wave;
      // The ring with its warp and wave, and its wake back along the path, as the shader pads them.
      const reach = R + core * 1.7 + 0.08 + 0.09 * old + wave + 0.22 * (0.4 + old);
      grow(u, x, y, z, reach, reach);
      grow(u, x - ax * wake, y - ay * wake, z - az * wake, reach, reach);
    }
    if (u[1] > 0.003) grow(u, 0, SRC_Y + 0.85, 0, 0.55, 0.95);
    if (u[3] > 0.004) grow(u, 0, VEIL_Y, 0, 1.9 * u[4], 0.7 * u[4]); // the sheet turns: bound it round
  };
}

export const plume = picture({ id: 'plume', name: 'PLUME', frag: FRAG, size: WAKE / 4 + RINGS, share: 0.7, texture: noise, create });
