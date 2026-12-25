import { picture } from './picture';
import { spring, type Sound } from './stage-sound';

/**
 * FERRO: a mound of glossy black ferrofluid on a satin plate in studio light, the music the magnet under it.
 * Each note sends a ripple ring from the crown out across the dome, the bass raises the spikes, the drums
 * shoot the centre spires up on the kick and make the tips quiver, the pad swells the dome and brightens the
 * softboxes, the lead lights the LED ring and its pool on the plate. In silence it melts back into a smooth
 * breathing mirror dome.
 */
const RINGS = 4; // ripple rings alive at once, the oldest reused
const RING = 20;
const RING_START = 0.16; // rad of polar angle from the top
const RING_V = 2.1; // rad/s

const FRAG = `#define uField U[0].x     // spike height drive
#define uKick U[0].y      // the centre spires shoot up most
#define uQuiver U[0].z    // signed
#define uCrown U[0].w     // crown rotation (rad)
#define uRipple U[1].xy   // the beat's ripple over the spikes: front (polar rad), amplitude
#define uDensity U[1].z
#define uSharp U[1].w
#define uRad U[2].xyx     // dome radii
#define uWob U[2].z
#define uFull U[2].w
#define uRing U[3].x      // LED ring
#define uPool U[3].y      // pool light on the plate
#define uStrip U[3].z     // softbox gain
#define uPh U[3].w        // slow phase of the wobble
#define uAz U[4].x
#define uEl U[4].y
#define uArpOn U[4].z     // any ring alive
#define uArp(i) U[5 + (i)].xy // a note's ring: front (polar rad), height
vec3 uCamPos, uCamF, uCamR, uCamU;
const float NSP = 190.0;           // spherical Fibonacci points over the full sphere (upper half = crown)
const float HMAX = 0.6;            // spike height at field 1, centre of the crown
const float GCAP = 1.15;           // soft cap on field x ripple x quiver
const float SINK = 0.11;           // rest apex depth below the dome (keeps the rest dome smooth)
const float SPIKE_K = 0.08;        // smin fillet spike -> dome
const float SPIKE_UP = 0.9;        // how far spikes lean toward vertical (0 = along the dome normal)
const float SIN_A = 0.33, COS_A = 0.944; // spike half angle
const float PLATE_R = 1.5, PLATE_Y = -0.07;
const float STRIP_I = 9.0;         // softbox radiance
const float PHI = 1.61803398875;

float sq(float x) { return x * x; }

float sdEll(vec3 p, vec3 r) {
  float k0 = length(p / r), k1 = max(length(p / (r * r)), 1e-5);
  return k0 * (k0 - 1.0) / k1;
}

float sdPlate(vec3 p) {
  const float er = 0.035;
  vec2 d = vec2(length(p.xz) - PLATE_R + er, abs(p.y - PLATE_Y * 0.5) + PLATE_Y * 0.5 + er);
  return min(max(d.x, d.y), 0.0) + length(max(d, 0.0)) - er;
}

// One spike: index i of the spherical Fibonacci set, p in the crown's rotated frame.
float spike(vec3 p, float i, float tipR) {
  float m = 1.0 - 1.0 / NSP;
  float ph = TAU * fract(i * PHI);
  float ct = m - 2.0 * i / NSP;
  float st = sqrt(max(0.0, 1.0 - ct * ct));
  vec3 q = vec3(cos(ph) * st, ct, sin(ph) * st);
  float th = acos(clamp(ct, -1.0, 1.0));             // polar angle from the top
  // graded crown: a tall central spire cluster stepping down in rings. uFull (phrase swell) lifts the
  // centre most and the rings only a little, so a peak reads as a taller crown, not an even spike field
  float crown = mix(0.14 + 0.1 * uFull, 1.0, pow(smoothstep(1.2, 0.0, th), mix(1.7, 1.3, uFull)))
              * (1.0 - smoothstep(0.82, 1.08, th));
  float h0 = hash11(i * 1.37 + 0.5);
  // outer rings thin out: past ~0.45 rad a growing share of points stays sunk, keeping the shoulder smooth
  float keep = smoothstep(0.0, 0.12, mix(1.15, -0.2, smoothstep(0.45, 0.98, th)) - hash11(i * 2.71 + 0.3));
  float thr = 0.78 * th / 1.2 + 0.16 * h0;            // the crown grows outward from the top
  float dEff = uDensity - 0.55 * max(uDensity - 0.6, 0.0);   // rich peaks fill in the top, not the shoulder
  float dens = smoothstep(thr - 0.14, thr + 0.14, dEff) * keep;
  float rip = 1.0 + uRipple.y * exp(-sq((th - uRipple.x) / 0.24));
  float quiv = 1.0 + uQuiver * (h0 * 2.0 - 1.0);
  float vari = 0.88 + 0.12 * sin(uPh * 1.1 + h0 * TAU);
  float kickW = mix(0.3, 1.35, smoothstep(1.05, 0.0, th));
  float g = smin(max(uField + uKick * kickW, -0.2) * rip * quiv, GCAP, 0.35);   // soft cap keeps kick peaks below the HUD band
  float h = HMAX * g * crown * dens * vari;
  vec3 b = q * uRad;
  vec3 ax = normalize(normalize(q / uRad) + vec3(0.0, SPIKE_UP, 0.0));  // field lines lean spikes upright
  vec3 apex = b + ax * (h - SINK - tipR);            // rounded tip top at h - SINK
  vec3 lp = p - apex;
  float along = dot(lp, ax);
  vec2 q2 = vec2(length(lp - ax * along), -along);
  const vec2 c = vec2(SIN_A, COS_A);
  float d = length(q2 - c * max(dot(q2, c), 0.0));
  d *= (q2.x * c.y - q2.y * c.x < 0.0) ? -1.0 : 1.0;
  d = max(d - tipR, -dot(p - b, ax) - 0.22);           // cap the cone inside the dome
  return d;
}

// Nearest spikes via the inverse spherical Fibonacci lattice (Keinert et al. 2015): 4 candidates.
float spikes(vec3 p) {
  vec3 dir = normalize(p / uRad);
  vec3 P = vec3(dir.x, dir.z, dir.y);
  float n = NSP, m = 1.0 - 1.0 / n;
  float phi = min(atan(P.y, P.x), PI), cosT = P.z;
  float k = max(2.0, floor(log(max(n * PI * sqrt(5.0) * (1.0 - cosT * cosT), 1e-6)) / log(PHI * PHI)));
  float Fk = pow(PHI, k) / sqrt(5.0);
  vec2 F = vec2(round(Fk), round(Fk * PHI));
  vec2 ka = 2.0 * F / n;
  vec2 kb = TAU * (fract((F + 1.0) * PHI) - (PHI - 1.0));
  mat2 iB = mat2(ka.y, -ka.x, kb.y, -kb.x) / (ka.y * kb.x - ka.x * kb.y);
  vec2 cc = floor(iB * vec2(phi, cosT - m));
  float tipR = mix(0.034, 0.016, uSharp);
  float d = 1e5;
  for (int s = 0; s < 4; s++) {
    vec2 uv = vec2(float(s - 2 * (s / 2)), float(s / 2));
    float i = clamp(round(dot(F, uv + cc)), 0.0, n - 1.0);
    d = min(d, spike(p, i, tipR));
  }
  return d;
}

float mound(vec3 p) {
  vec3 dir = normalize(p / uRad + vec3(0.0, 1e-4, 0.0));
  float wob = uWob * (sin(dir.x * 3.1 + uPh * 1.3) * sin(dir.z * 2.7 - uPh * 0.9 + 1.0)
                    + 0.6 * sin(dir.y * 4.0 + dir.x * 2.0 - uPh * 1.1));
  float d = sdEll(p, uRad) - wob;
  // arp ripple rings: a crest with a shallow trough behind it, running out from the crown
  // (only near the surface: farther out the ~0.02 bump cannot change where the march lands)
  if (uArpOn > 0.0 && d < 0.06) {
    float th = acos(clamp(dir.y, -1.0, 1.0)), rp = 0.0;
    for (int k = 0; k < ${RINGS}; k++) {
      float x = (th - uArp(k).x) / 0.12;
      if (uArp(k).y > 0.0 && abs(x) < 2.6) rp += uArp(k).y * 1.6 * (x + 0.35) * exp(-x * x);
    }
    d -= rp * smoothstep(1.55, 1.15, th);
  }
  if (uField + max(uKick, 0.0) > 0.02 && d < HMAX * 1.8 + 0.05) {
    vec3 pr = p; pr.xz = rot2(uCrown) * pr.xz;
    d = smin(d, spikes(pr), SPIKE_K);
  }
  return d;
}

float map(vec3 p) { return smin(mound(p), sdPlate(p), 0.07); }

vec3 calcN(vec3 p) {
  const vec2 k = vec2(1.0, -1.0); const float e = 0.0015;
  return normalize(k.xyy * map(p + k.xyy * e) + k.yyx * map(p + k.yyx * e) +
                   k.yxy * map(p + k.yxy * e) + k.xxx * map(p + k.xxx * e));
}

float calcAO(vec3 p, vec3 n) {
  float occ = 0.0, sca = 1.0;
  for (int i = 0; i < 5; i++) {
    float h = 0.02 + 0.075 * float(i);
    occ += (h - map(p + n * h)) * sca;
    sca *= 0.75;
  }
  return sat(1.0 - 2.2 * occ);
}

float softShadow(vec3 ro, vec3 rd) {
  float res = 1.0, t = 0.04;
  for (int i = 0; i < 22; i++) {
    float h = mound(ro + rd * t);
    res = min(res, 9.0 * h / t);
    t += clamp(h, 0.03, 0.3);
    if (res < 0.002 || t > 3.0) break;
  }
  return sat(res);
}

// Studio: two warm softbox strips, one big faint cool panel, an accent LED ring low around the plate.
const vec3 S1C = normalize(vec3(-0.62, 0.72, 0.32));   // key strip, above left
const vec3 S2C = normalize(vec3(0.66, 0.52, -0.54));   // second strip, above right, behind
const vec3 PC  = normalize(vec3(0.75, 0.25, 0.62));    // cool panel, front right, low
const vec3 RC  = normalize(vec3(0.0, -0.22, -1.0));    // rim strip: a lit sweep low behind the subject
float panel(vec3 r, vec3 c, vec3 longAx, vec2 hs, float soft) {
  float z = dot(r, c);
  if (z <= 0.05) return 0.0;
  vec3 u = normalize(longAx - c * dot(longAx, c)), v = cross(c, u);
  vec2 q = vec2(dot(r, u), dot(r, v)) / z;
  vec2 e = abs(q) - hs;
  // a real softbox: soft edges and a hot centre falling off toward the ends and sides
  float fall = (1.0 - 0.55 * sq(sat(abs(q.x) / hs.x))) * (1.0 - 0.35 * sq(sat(abs(q.y) / hs.y)));
  return fall * (1.0 - smoothstep(-soft * 1.6, soft * 1.6, e.x)) * (1.0 - smoothstep(-soft, soft * 1.4, e.y));
}
vec3 env(vec3 r, float rough) {
  float s = 0.014 + rough;
  vec3 c = uFloor * (0.5 + 1.3 * sat(r.y));                        // dark studio ceiling: the fluid stays black
  c += uWarm * STRIP_I * uStrip * panel(r, S1C, vec3(0.25, 0.0, 1.0), vec2(1.25, 0.11), s);
  c += uWarm * STRIP_I * uStrip * 0.75 * panel(r, S2C, vec3(0.0, 1.0, 0.0), vec2(0.9, 0.1), s);
  c += vec3(0.55, 0.68, 0.95) * 0.16 * panel(r, PC, vec3(0.0, 1.0, 0.0), vec2(0.9, 0.7), s + 0.15);
  c += uAccent * uRing * 0.45 * exp(-sq((r.y - 0.06) / (0.022 + rough * 0.4)));   // LED ring: a crisp line, not a tint
  // below the horizon: the dark plate, with the accent pool near the mound
  float below = smoothstep(0.02, -0.08, r.y);
  c = mix(c, uFloor * 1.2 + uAccent * uPool * 0.04, below);
  // rim: grazing reflections catch a cool-white sweep behind, so the silhouette reads against the stage
  c += vec3(0.62, 0.7, 0.82) * 0.9 * panel(r, RC, vec3(1.0, 0.0, 0.0), vec2(2.6, 0.45), s + 0.12);
  return c;
}

/** The camera looks at the mound from some 28 degrees above the plate. */
void aim() {
  vec3 dir = vec3(cos(uEl) * sin(uAz), sin(uEl), cos(uEl) * cos(uAz));
  uCamPos = vec3(0.0, 0.1, 0.0) + 4.5 * dir;
  uCamF = -dir;
  uCamR = normalize(cross(uCamF, vec3(0, 1, 0)));
  uCamU = cross(uCamR, uCamF);
}

void main() {
  aim();
  vec2 px = vUv * uRes;
  float scale = min(uRes.y, uRes.x / 1.3);
  vec2 sp = (px - vec2(0.5, 0.45) * uRes) / scale;
  vec3 rd = normalize(sp.x * uCamR + sp.y * uCamU + 2.05 * uCamF);
  vec3 ro = uCamPos;

  // background: near-black stage, a faint radial lift behind the form (the rim light separates it)
  vec3 bg = uFloor * (0.46 + 0.42 * exp(-dot(sp, sp) * 3.0));
  vec3 col = bg;

  // bounding sphere around plate + crown
  vec3 bc = vec3(0.0, 0.25, 0.0); const float br = 1.75;
  vec3 oc = ro - bc;
  float bb = dot(oc, rd), cq = dot(oc, oc) - br * br, disc = bb * bb - cq;
  if (disc > 0.0) {
    float t = max(-bb - sqrt(disc), 0.0), tEnd = -bb + sqrt(disc);
    bool hit = false;
    for (int i = 0; i < 100; i++) {
      float d = map(ro + rd * t);
      if (d < 0.0007 * t) { hit = true; break; }
      t += d * 0.85;
      if (t > tEnd) break;
    }
    if (hit) {
      vec3 p = ro + rd * t;
      vec3 n = calcN(p);
      vec3 v = -rd;
      float ao = calcAO(p, n);
      float dm = mound(p), dp = sdPlate(p);
      float isPlate = smoothstep(-0.015, 0.015, dm - dp);
      float rr = length(p.xz);
      float nv = max(dot(n, v), 0.0);
      vec3 r = reflect(rd, n);
      float key = max(dot(n, S1C), 0.0);

      // black ferrofluid: clear-coat dielectric over albedo ~0.01
      // fillets (near the dome surface, normal bent away from the dome's) mirror the softboxes as dozens of
      // small crescents: damp them so only the dome streak and a few spike-flank highlights stay
      float nearDome = 1.0 - smoothstep(0.015, 0.17, sdEll(p, uRad));
      float bent = smoothstep(0.04, 0.3, 1.0 - dot(n, normalize(p / (uRad * uRad))));
      float fillet = nearDome * bent;
      float Ff = 0.045 + 0.955 * pow(1.0 - nv, 5.0);
      vec3 fluid = 0.006 * (uWarm * key * 0.9 + 0.05) * ao;
      fluid += env(r, 0.008) * Ff * mix(0.2, 1.0, ao * ao) * (1.0 - 0.88 * fillet);
      fluid += uAccent * uPool * 0.025 * exp(-max(p.y, 0.0) * 18.0) * ao;  // pool spill at the foot only

      // satin plate: graphite, key shadow, contact AO, accent pool at the mound's edge
      // (shaded only where the plate shows: the shadow march is the costliest step, and fluid needs none)
      col = fluid;
      if (isPlate > 0.0) {
        float sh = softShadow(p + n * 0.01, S1C);
        float Fp = 0.03 + 0.5 * pow(1.0 - nv, 5.0);
        vec3 plate = 0.007 * uWarm * key * sh + uFloor * 0.45;   // faint key: a near-black stage, the shadow still reads
        plate += env(r, 0.32) * Fp * (0.35 + 0.65 * sh) * 0.4;   // dim satin sheen: the stage stays near-black
        plate *= ao;
        float edge = max(rr - uRad.x, 0.0);
        plate += uAccent * uPool * exp(-edge * 8.0) * ao * 0.05;
        float fade = smoothstep(PLATE_R - 0.4, PLATE_R - 0.02, rr);
        plate = mix(plate, bg * mix(0.6, 1.0, sh), fade);
        col = mix(fluid, plate, isPlate);
      }
    } else if (rd.y < 0.0) {
      // the floor plane under the plate, with the mound's soft key shadow
      vec3 pf = ro + rd * (PLATE_Y - ro.y) / rd.y;
      col *= mix(0.7, 1.0, softShadow(pf + vec3(0.0, 0.01, 0.0), S1C));
    }
  }
  o = vec4(max(col, 0.0), 1.0);
}`;

/** An envelope follower: `a` seconds up, `r` down. */
const follow = (x: number, to: number, dt: number, a: number, r: number) => x + (to - x) * (1 - Math.exp(-dt / (to > x ? a : r)));
const sat = (x: number) => Math.min(1, Math.max(0, x));

function create(): (s: Sound, u: Float32Array) => void {
  const field = spring(1.1, 0.8); // swells and settles with the phrase, no jitter per hit
  const kick = spring(3, 0.62); // a punchy rise, one soft rebound
  const full = spring(0.35, 1);
  const quiver = spring(8, 0.32);
  const crown = spring(1.3, 0.8);
  const swell = spring(1.6, 0.5);
  const wob = spring(1, 1);
  const az = spring(0.4, 1);
  const m = { bass: 0.5, drums: 0.5, pad: 0.5, lead: 0.5, turn: 0.5, ph: 0.5 };
  m.bass = m.drums = m.pad = m.lead = m.turn = m.ph = 0;
  let next = 0;
  let started = false;

  return (s, u) => {
    const { dt, t, part, energy } = s;
    const on = 1 - s.silence;
    m.bass = follow(m.bass, part[1], dt, 0.25, 1.2);
    m.drums = follow(m.drums, part[2], dt, 0.02, 0.6); // gone within a beat or two of a mute
    m.pad = follow(m.pad, part[3], dt, 0.7, 1.6);
    m.lead = follow(m.lead, part[4], dt, 0.05, 0.45);
    const bass = sat(m.bass * 1.5);
    const drums = sat((m.drums - 0.08) / 0.22);
    const pad = sat(m.pad * 1.6) * on;
    const lead = sat(m.lead * 1.4) * on;

    // Drums without bass keep a low crown just under the surface for the kicks to punch up.
    field.step((bass * (0.55 + 0.65 * energy) + 0.3 * drums * (1 - bass)) * on, dt);
    u[0] = Math.max(-0.2, field.x);
    const height = Math.min(1, u[0]);
    kick.step(0, dt);
    if (s.kickNow > 0) kick.v += 13 * s.kickNow * (1.5 - 0.5 * height); // a low crown takes a bigger punch
    u[1] = kick.x;
    quiver.step(0, dt);
    if (s.hitNow > 0) quiver.v += 2.4 * s.hitNow * (0.5 + s.high);
    u[2] = quiver.x;
    // The crown turns about one spike step on the bar; every beat runs a small wave out over the spikes.
    if (s.beatNow === 1) m.turn += 0.2618;
    u[3] = crown.step(m.turn, dt);
    if (m.turn > 100) {
      m.turn -= Math.PI * 32;
      crown.x -= Math.PI * 32;
    }
    if (s.beatNow > 0) {
      u[4] = 0;
      u[5] = 0.3 * s.beatNow;
    }
    u[4] += 3.2 * dt;
    u[5] *= Math.exp(-dt / 0.5);
    u[6] = Math.min(1, 0.08 + 0.7 * s.rich + 0.25 * energy);
    u[7] = sat((s.bright - 0.2) / 0.7);

    swell.step(0, dt);
    if (s.beatNow > 0) swell.v += (s.beatNow === 1 ? 0.5 : 0.18) * Math.max(drums, bass);
    if (s.kickNow > 0) swell.v -= 0.06 * s.kickNow; // fluid pulled into the spikes
    const breath = 0.035 * Math.sin((t * Math.PI * 2) / 5.5) * (0.3 + 0.7 * Math.max(s.silence, sat(m.pad * 1.6)));
    u[8] = (1 + 0.02 * swell.x - 0.015 * breath + 0.025 * pad) * (1 - 0.03 * height);
    u[9] = 0.6 * (1 + breath + 0.08 * swell.x + 0.07 * pad) * (1 - 0.06 * height);
    u[10] = wob.step(0.004 + 0.004 * on + 0.016 * pad, dt); // a near-still mirror without the pad
    u[11] = full.step(sat((energy - 0.3) / 0.45) * on * bass, dt); // peak phrases fill the crown out
    u[12] = 3 * lead;
    u[13] = 1.4 * lead;
    u[14] = 0.72 + 0.5 * Math.max(pad, 0.5 * s.silence);
    m.ph += dt * (0.45 + 0.9 * energy);
    u[15] = m.ph;
    // The camera sways around the mound over the loop.
    const sway = 0.34 * Math.sin(Math.PI * 2 * s.phase);
    if (!started) az.x = sway;
    started = true;
    u[16] = az.step(sway, dt);
    u[17] = 0.49 + 0.03 * Math.sin(t * 0.21);

    if (s.noteNow > 0) {
      u[RING + 4 * next] = RING_START;
      u[RING + 4 * next + 1] = 0.021 * (0.5 + 0.5 * s.noteNow);
      next = (next + 1) % RINGS;
    }
    u[18] = 0;
    for (let i = RING; i < RING + 4 * RINGS; i += 4) {
      u[i] += RING_V * dt;
      u[i + 1] *= Math.exp(-dt / 0.42);
      if (u[i] >= RING_START + RING_V * 1.2 || u[i + 1] <= 2e-4) u[i + 1] = 0;
      else u[18] = 1;
    }
  };
}

/** The costliest march of the three: at the full side a MacBook Air M4 misses frames at 2560x1440. */
export const ferro = picture({ id: 'ferro', name: 'FERRO', frag: FRAG, size: 5 + RINGS, share: 0.85, create });
