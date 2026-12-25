import { picture } from './picture';
import { spring, type Sound } from './stage-sound';

/**
 * FOLD: a heavy pleated band of graphite and bone in the dark. The notes run as light along its ridges, the
 * bass is the height of the wave that travels through it, the drums squeeze the pleats and turn the band on
 * the bar, the pad is its two-bar breath and the amber on the bone faces, the lead lights the LEDs in the
 * creases.
 */
const HALF_L = 2.25; // the band's half length
const NOTE_V = 6; // a note's pulse runs from end to end in some 0.8 s
const NOTES = 8;
const KICK = 20;
const ARP = 24;

const FRAG = `#define uPhi U[0].x
#define uWaveAmp U[0].y
#define uTwist U[0].z
#define uLift U[0].w
#define uPleatN U[1].x
#define uPleatA U[1].y
#define uWidth U[1].z
#define uPad U[1].w
#define uLead U[2].x
#define uFlash U[2].y
#define uFlutter U[2].z
#define uFlutterPh U[2].w
#define uGlow U[3].x
#define uEmber U[3].y
#define uLight U[3].z
#define uShine U[3].w
#define uYaw U[4].x
#define uPitch U[4].y
#define uDist U[4].z
#define uKick U[5]            // age and strength of the last kick, and of the one before
#define uArp(i) U[6 + (i)].xy // a note's pulse: age (s), strength
const float HALF_L = ${HALF_L.toFixed(3)};
const float ARP_V = ${NOTE_V.toFixed(3)};
vec3 uCamPos, uCamF, uCamR, uCamU, uKeyDir, uFillDir, uRimDir, uBackDir;
float uFocal, uPix;
const float THICK = 0.019;     // half thickness
const float CREASE_R = 0.006;  // crease softening
const float TWIST_RATE = 0.55;
const float KV = 4.5;          // compression pulse speed (units/s)
const float KA = 4.8;          // pulse spring decay (zeta * omega)
const float KB = 13.0;         // pulse spring damped angular frequency
const float WK = 1.55;         // spine wave number

// shading globals, filled by band() on the last call
float gM, gU, gSide, gDm, gHw;
// the edge sub-samples reuse the centre sample's shadow and occlusion (they vary slowly)
bool gSub = false;
float gSh = 0.6, gOcc = 0.8;

float kh(float tau) { return tau > 0.0 ? exp(-KA * tau) * sin(KB * tau) : 0.0; }
float kH(float tau) {
  tau = max(tau, 0.0);
  float e = exp(-KA * tau);
  return (KB - e * (KA * sin(KB * tau) + KB * cos(KB * tau))) / (KA * KA + KB * KB);
}
float sabs(float x, float r) { return sqrt(x * x + r * r) - r; }

float band(vec3 p) {
  float s = p.x;
  float wv = WK * s - uPhi;
  // spine: a loose open S in depth, a gentle arch, and the travelling dance wave (the bass), mostly
  // in the screen's up-down so its height reads from the front
  vec2 c = vec2(0.08 - 0.05 * s * s + 0.32 * sin(1.15 * s + 0.2) + uLift + uWaveAmp * 0.72 * sin(wv + 0.4),
                0.40 * sin(1.05 * s + 0.3) + uWaveAmp * 0.6 * sin(wv));
  float th = uTwist + TWIST_RATE * s + 0.35 * uWaveAmp * cos(wv);
  vec2 q = rot2(th) * (p.yz - c);
  float yl = q.x, zl = q.y;
  // material coordinate: kicks send a compression pulse from the centre out
  float a = abs(s);
  float t1 = uKick.x - a / KV, t2 = uKick.z - a / KV;
  float m = s + sign(s) * KV * (uKick.y * (kH(uKick.x) - kH(t1)) + uKick.w * (kH(uKick.z) - kH(t2)));
  float dm = max(1.0 + uKick.y * kh(t1) + uKick.w * kh(t2), 0.35);
  float P = 2.0 * HALF_L / uPleatN;
  float Pw = P / dm;
  // constant facet length: squeezed pleats get deeper, opened ones flatter
  float f2 = 0.25 * P * P + 4.0 * uPleatA * uPleatA;
  float A = 0.5 * sqrt(max(f2 - 0.25 * Pw * Pw, 1e-5));
  // free edges flutter on hits
  float e = sat((abs(yl) - 0.2) / (uWidth - 0.2));
  zl -= uFlutter * e * e * sin(m * 9.0 + yl * 2.0 - uFlutterPh);
  // zigzag profile, folded into one facet: ridge (front peak) at u = 0, valley at |u| = 0.5
  float u = fract(m / P + 0.5) - 0.5;
  float hw = sabs(0.5 * Pw, CREASE_R);
  float s1 = sabs(u * Pw, CREASE_R);
  float s2 = hw - sabs(hw - s1, CREASE_R);
  vec2 pa = vec2(s2, zl - A), ba = vec2(hw, -2.0 * A);
  float h = sat(dot(pa, ba) / dot(ba, ba));
  float dist = length(pa - ba * h);
  gM = m; gU = s2 / hw; gSide = ba.x * pa.y - ba.y * pa.x; gDm = dm; gHw = hw;
  float d = dist - THICK;
  d = max(d, abs(yl) - uWidth);
  d = max(d, (abs(m) - HALF_L) / dm);
  return d;
}

vec3 calcNormal(vec3 p) {
  const vec2 k = vec2(1.0, -1.0);
  const float h = 0.0012;
  return normalize(k.xyy * band(p + k.xyy * h) + k.yyx * band(p + k.yyx * h) +
                   k.yxy * band(p + k.yxy * h) + k.xxx * band(p + k.xxx * h));
}

float softShadow(vec3 ro, vec3 rd) {
  float res = 1.0, t = 0.025;
  for (int i = 0; i < 32; i++) {
    float h = band(ro + rd * t);
    res = min(res, 9.0 * h / t);
    t += clamp(h * 0.8, 0.008, 0.3);   // small minimum step: a longer one skips the thin sheet (light streaks)
    if (res < 0.005 || t > 3.5) break;
  }
  res = sat(res);
  return res * res * (3.0 - 2.0 * res);
}

float calcAO(vec3 p, vec3 n) {
  float occ = 0.0, sca = 1.0;
  for (int i = 0; i < 5; i++) {
    float h = 0.012 + 0.03 * float(i);
    occ += (h - band(p + n * h)) * sca;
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

// arp: comet-shaped pulses running from the m = -HALF_L end to the other
float arpAt(float m) {
  float a = 0.0;
  for (int i = 0; i < ${NOTES}; i++) {
    vec2 p = uArp(i);
    if (p.y <= 0.0) continue;
    float dx = m - (-HALF_L - 0.3 + ARP_V * p.x);
    a += p.y * (dx > 0.0 ? exp(-dx * dx / (0.07 * 0.07)) : exp(dx / 0.22));
  }
  return a;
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
  col += uWarm * 0.0009 * uLight / 2.3 * exp(-r2 * 3.0);
  col += uAccent * 0.0012 * uGlow * exp(-r2 * 3.5);
  vec3 bg = col;

  vec2 tb = boxHit(ro, rd, vec3(2.45, 1.75, 1.75));
  if (tb.x < tb.y && tb.y > 0.0) {
    float t = max(tb.x, 0.0);
    bool hit = false;
    float cone = 1e9;   // closest approach in pixels: a near miss is an edge pixel
    for (int i = 0; i < 110; i++) {
      float d = band(ro + rd * t);
      if (d < 0.0005 * t) { hit = true; break; }
      cone = min(cone, d / (t * uPix));
      t += d * 0.7;
      if (t > tb.y) break;
    }
    aux.x = (!hit && cone < 1.5) ? 1.0 : 0.0;
    if (hit) {
      vec3 p = ro + rd * t;
      vec3 n = calcNormal(p);
      band(p);
      float m = gM, uu = gU, front = step(0.0, gSide), dm = gDm, hw = gHw;
      aux.y = m; aux.z = 1.0;
      vec3 v = -rd;
      if (dot(n, v) < 0.0) n = -n;
      float ndv = max(dot(n, v), 0.0);

      // material: graphite outer face, warm bone inner face (the pad warms it further)
      vec3 alb = mix(uWarm * 0.40, vec3(0.040, 0.043, 0.050), front);
      float shine = mix(uShine * 0.5, uShine, front);
      float f0 = mix(0.03, 0.045, front);

      vec3 L = uKeyDir;
      float ndl = max(dot(n, L), 0.0);
      float occ = gOcc, sh = gSh;
      if (!gSub) {
        occ = calcAO(p, n);
        sh = ndl > 0.0 ? softShadow(p + n * 0.01, L) : 0.0;
        gOcc = occ; gSh = sh;
      }
      sh *= step(0.0, ndl - 1e-4);
      vec3 hv = normalize(L + v);
      float ndh = max(dot(n, hv), 0.0);
      float fr = f0 + (1.0 - f0) * pow(1.0 - max(dot(v, hv), 0.0), 5.0);
      float spec = (shine + 8.0) / 25.13 * pow(ndh, shine) * fr;
      vec3 key = uWarm * uLight * (alb * ndl + spec * ndl) * sh;

      vec3 fill = vec3(0.55, 0.7, 1.0) * 0.12 * (alb * max(dot(n, uFillDir), 0.0));
      float fres = pow(1.0 - ndv, 3.0);
      vec3 rim = uWarm * 1.2 * fres * sat(dot(n, uRimDir)) * (0.4 + 0.6 * occ);
      // cool steel back light from behind right: carves the dark edges out of the stage
      vec3 back = vec3(0.72, 0.8, 1.0) * 0.36 * pow(1.0 - ndv, 2.0) * sat(dot(n, uBackDir)) * (0.3 + 0.7 * occ);
      vec3 amb = (alb * 0.035 + 0.002) * occ;
      // pad: an amber light wraps the bone faces from the front and breathes with the pad
      vec3 pad = vec3(1.0, 0.58, 0.28) * uPad * (1.0 - front) * alb * (0.25 + 0.75 * ndv) * (0.35 + 0.65 * occ) * 0.32;
      col = key + fill + rim + back + amb + pad;
      // depth: the near end comes forward, the far end sinks into the stage
      float dep = sat((t - length(ro) + 1.4) / 3.0);
      col *= mix(1.12, 0.62, dep);
      col = mix(col, bg, 0.2 * dep);

      // LED light along the crease ridges facing the camera. The core is thinner than a pixel, so it
      // is widened to the pixel's footprint on the surface with its energy kept (no shimmer).
      float rr = mix(1.0 - uu, uu, front);         // 0 on the ridges facing out of this face
      float dw = rr * hw;
      float fs = t * uPix / max(ndv, 0.3);
      float rw2 = 0.004 * 0.004 + 0.12 * fs * fs;
      float ridge = exp(-dw * dw / rw2) * 0.004 * inversesqrt(rw2);
      float halo = exp(-dw * dw / (0.03 * 0.03));
      float squeeze = max(dm - 1.0, 0.0);
      // drums add the squeeze and the kick flash; the lead lights the cores (not the facets)
      float glow = 0.03 * (0.35 + 0.65 * uGlow) + uFlash * 0.18 + squeeze * 1.3 + uEmber;
      float arp = arpAt(m);
      float facing = 0.35 + 0.65 * sat(dot(n, v));
      // the LED's light falls a little way into the fold, coloured by the facet it lands on
      float spill = exp(-dw / 0.02) * (1.0 - ridge);
      float near = mix(1.0, 0.65, dep);
      float core = glow + 0.5 * uLead + 1.6 * arp;
      float lit = glow + 0.18 * uLead + 1.2 * arp;
      col += uAccent * facing * near * (core * ridge * 2.1 + lit * halo * 0.02 * occ);
      col += uAccent * (alb * 0.35 + 0.006) * lit * spill * occ * near;
      // the arp pulse also lights the facets around its head, so it reads as light travelling
      col += uAccent * arp * near * occ * (0.006 + 0.15 * alb) * (0.4 + 0.6 * facing);
      // the lead runs the cores hot: they whiten toward the warm key colour
      col += uWarm * ridge * facing * near * (1.6 * uLead * uLead + 0.5 * max(glow - 0.32, 0.0) + 0.8 * arp);
    }
  }
  return col;
}

/** The camera circles the band and the lights ride with it; an upright window turns the band upright. */
void aim() {
  float aspect = uRes.x / uRes.y, cp = cos(uPitch), sp = sin(uPitch);
  float roll = sat((1.0 - aspect) / 0.2) * PI * 0.5 - 0.1;
  float fit = max(4.6 / max(aspect, 1.0 / aspect), 2.66 / 0.78);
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
  float gp = (abs(dFdx(aux.y)) + abs(dFdy(aux.y))) * uPleatN / (2.0 * HALF_L);
  // silhouettes, near misses and dense pleats get three more samples (rotated grid); a contrast
  // edge inside the band (LED lines, facet light) gets two. One loop, so a SIMD quad pays its max.
  bool edge = aux.x > 0.5 || gh > 0.0 || gp > 0.3;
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

function create(): (s: Sound, u: Float32Array) => void {
  const speed = spring(0.35, 1, 0.1);
  const wave = spring(0.9, 0.7);
  const twist = spring(0.7, 0.8, 1.7); // both faces show from the first frame
  const flutter = spring(3, 0.8);
  const quiet = spring(0.6, 1);
  const still = spring(0.5, 1, 1);
  const glow = spring(3.5, 0.9);
  const rich = spring(0.15, 1, 0.4);
  const bright = spring(0.3, 1, 0.4);
  const energy = spring(0.2, 1);
  const yaw = spring(0.2, 1);
  const pitch = spring(0.2, 1);
  const pad = spring(0.6, 1);
  const lead = spring(4, 0.9);
  const m = { drums: 0.5, bass: 0.5, turn: 1.7 };
  m.drums = m.bass = 0;
  let next = 0;
  let started = false;

  return (s, u) => {
    const { dt, t, part } = s;
    if (!started) {
      started = true;
      for (let i = 0; i < NOTES; i++) u[ARP + 4 * i] = 99;
      u[KICK] = u[KICK + 2] = 10;
    }
    const hush = still.step(s.silence, dt);
    const breath = 0.5 + 0.5 * Math.sin((t * Math.PI * 2) / 6.5);
    const q = Math.min(1, Math.max(0, quiet.step(Math.min(1, Math.max(s.silence, 1 - 3 * s.level)), dt)));
    m.drums = Math.max(part[2], m.drums * Math.exp(-dt / 0.7));
    m.bass = Math.max(part[1], m.bass * Math.exp(-dt / 0.35));
    const drums = Math.min(1, Math.max(0, (m.drums - 0.12) / 0.35));
    // A crest passes every four beats, near still in a breath.
    speed.step(((1 - q) * Math.PI) / (2 * s.beat) + q * 0.1, dt);
    u[0] = (u[0] + speed.x * dt) % (Math.PI * 200);
    wave.step((1 - q) * Math.min(1.15, m.bass + 0.1 * s.energy + 0.25 * s.kick), dt);
    u[1] = 0.035 + 0.012 * hush * breath + 0.21 * Math.max(0, wave.x);
    if (s.beatNow === 1) m.turn += (Math.PI / 12) * drums;
    m.turn += 0.02 * s.silence * dt;
    if (m.turn > Math.PI * 4) {
      m.turn -= Math.PI * 2;
      twist.x -= Math.PI * 2;
    }
    u[2] = twist.step(m.turn, dt);
    u[3] = 0.03 * hush * (breath - 0.5);
    const p = Math.min(1, Math.max(0, pad.step(part[3], dt)));
    const swell = 0.5 - 0.5 * Math.cos(Math.PI * s.bar);
    u[4] = 28 + 10 * rich.step(s.rich, dt);
    u[5] = 0.074 * (1 - 0.2 * hush + 0.06 * hush * (breath - 0.5) + 0.34 * p * (swell - 0.25));
    u[6] = 0.88 * (1 + 0.07 * p * (swell - 0.5));
    u[7] = p * (0.6 + 0.4 * swell);
    u[8] = Math.min(1.2, Math.max(0, lead.step(part[4], dt)));
    u[9] = s.kick;
    u[10] = 0.018 * Math.max(0, flutter.step((1 - q) * drums * Math.min(1, 0.5 * s.hit + 0.4 * s.high), dt));
    u[11] += dt * (4 + 3 * s.high);
    u[12] = Math.max(0, glow.step(s.level ** 0.6, dt));
    u[13] = 0.05 * q * (0.6 + 0.4 * breath);
    u[14] = 2.3 * (1 - 0.2 * hush);
    u[15] = 16 + 48 * bright.step(s.bright, dt);
    const loop = Math.PI * 2 * s.phase;
    u[16] = yaw.step(0.5 * Math.sin(loop) + 0.12 * Math.sin(t * 0.05), dt);
    u[17] = pitch.step(0.2 + 0.07 * Math.sin(2 * loop + 0.7) + 0.03 * hush * breath, dt);
    u[18] = 6.2 * (1 - 0.06 * Math.min(1, energy.step(s.energy, dt)));

    u[KICK] += dt;
    u[KICK + 2] += dt;
    if (s.kickNow > 0) {
      u.copyWithin(KICK + 2, KICK, KICK + 2);
      u[KICK] = 0;
      u[KICK + 1] = 1.15 * s.kickNow;
    }
    for (let i = 0; i < NOTES; i++) if ((u[ARP + 4 * i] += dt) > (2 * HALF_L + 1.5) / NOTE_V) u[ARP + 4 * i + 1] = 0;
    if (s.noteNow > 0) {
      u[ARP + 4 * next] = 0;
      u[ARP + 4 * next + 1] = s.noteNow;
      next = (next + 1) % NOTES;
    }
  };
}

export const fold = picture({ id: 'fold', name: 'FOLD', frag: FRAG, size: 6 + NOTES, create });
