import { LANES } from './stage-feed';

/**
 * OWNS: HORIZON's WebGL2 picture (`horizon.ts` is the look): the sky with the input's sun, the road in
 * perspective, each lane's loop as a run of standing blades, their reflection in the road, and the bloom
 * over all of it. It draws on a canvas of its own, which the look blits onto the stage canvas.
 *
 * The geometry never moves on the CPU: a lane's loop is one row of a `SLATS` x `LANES` texture, uploaded
 * when its form changes, and the vertex shader places every blade from the loop phase. A frame hands the
 * GPU typed arrays and integers only, so nothing here allocates in the steady state (invariant 6).
 *
 * Where the browser draws WebGL in software, the stage canvas reads every picture back and waits for it:
 * over 100 ms a frame at 1920x1080. There the picture is `soft`: the same passes at a fraction of the size
 * without the reflections and the loop's far repeat (as reduced motion leaves them out everywhere), and the
 * look draws it only every few frames. `horizon.ts` decides it by time, since no browser says it: SwiftShader passes `failIfMajorPerformanceCaveat`, and a Firefox that
 * resists fingerprinting names no renderer.
 *
 * It holds to what a browser that resists fingerprinting grants (224 fragment uniform vectors, 8
 * varyings, 8 texture units, 2048 px a side): a side of the picture never passes `MAX_SIDE`.
 */

/** Ridges a lane's loop is cut into, and the points across each: a ridge's crest is that slice of the
 * loop's own envelope, left to right. */
export const SLATS = 84;
export const SUB = 16;
/** A lane's row in the peaks texture: one texel a point. */
export const COLUMNS = SLATS * SUB;
/** Times the loop repeats down the road, so it runs into the horizon with no seam. */
const COPIES = 2;
const MAX_SIDE = 2048;
/** The same on software GL. */
const SOFT_SIDE = 480;
/** World z of the loop's far end: the now line is at z = 1, the camera at z = 0. */
export const Z_FAR = 8.5;
/** The share of the loop that has passed the now line and still shows, between it and the camera. */
export const WAKE = 0.06;

/** Per lane, four floats each: `tint` r g b brightness, `wake` r g b hit light, `state` head (a take's, of
 * its span; an overdub's, the loops it has written), span (a take in flight's, in loops; else 0), armed, cue,
 * `close` the wave of a take just closed: where (loops ahead of now) and how strong. */
export interface HorizonUniforms {
  tint: Float32Array;
  wake: Float32Array;
  state: Float32Array;
  close: Float32Array;
  /** phase, selected lane, beat envelope, dim. */
  frame: Float32Array;
  /** input level, clip, core, beats in the loop. */
  input: Float32Array;
  /** beats a bar, loop moving (0..1), loop present, time in seconds. */
  grid: Float32Array;
}

export function createUniforms(): HorizonUniforms {
  return {
    tint: new Float32Array(LANES * 4),
    wake: new Float32Array(LANES * 4),
    state: new Float32Array(LANES * 4),
    close: new Float32Array(LANES * 4),
    frame: new Float32Array(4),
    input: new Float32Array(4),
    grid: new Float32Array(4),
  };
}

/** The camera, in the picture's own px, top-left origin. */
export interface Camera {
  w: number;
  h: number;
  /** The horizon's height. */
  hy: number;
  /** From the horizon down to the now line. */
  drop: number;
  /** Half the road's width at the now line. */
  half: number;
}

/** A lane's centre and half width in road units (the road spans -1..1). */
export const LANE_PITCH = 2 / LANES;
export const LANE_HALF = LANE_PITCH * 0.4;
/** A full-level blade's height, in px at the now line over the road's half width. */
const TALL = 0.15;

const QUAD = `#version 300 es
void main() {
  vec2 p = vec2(float((gl_VertexID & 1) << 2), float((gl_VertexID & 2) << 1));
  gl_Position = vec4(p - 1.0, 0.0, 1.0);
}`;

const HEAD = `#version 300 es
precision highp float;
precision highp int;
uniform vec4 uCam;   // w, h, horizon y, drop
uniform vec4 uCam2;  // road half px, z far, wake, tall
uniform vec4 uFrame; // phase, selected, beat, dim
uniform vec4 uGrid;  // beats a bar, moving, loop present, seconds
`;

// The ground behind everything: a night sky whose one light is the input, and the road under it.
const BACK = `${HEAD}
uniform vec4 uInput; // level, clip, core, beats in the loop
uniform vec4 uTint[${LANES}];
uniform vec4 uState[${LANES}];
uniform vec4 uClose[${LANES}];
uniform vec3 uBg;
uniform vec3 uCyan;
uniform vec3 uRec;
uniform vec3 uWarm;
out vec4 color;

float hash(vec2 p) {
  p = fract(p * vec2(123.34, 456.21));
  p += dot(p, p + 45.32);
  return fract(p.x * p.y);
}
// A line of half width w (px) around d = 0 (px), antialiased.
float line(float d, float w) { return 1.0 - smoothstep(w - 0.6, w + 0.6, abs(d)); }

void main() {
  vec2 px = vec2(gl_FragCoord.x, uCam.y - gl_FragCoord.y);
  float unit = uCam.y / 900.0;
  float cx = uCam.x * 0.5;
  float below = px.y - uCam.z;
  float level = uInput.x;
  vec3 sun = mix(uCyan, uRec, uInput.y);
  float R = uCam.y * (0.085 + 0.12 * level);
  vec2 centre = vec2(cx, uCam.z - R * 0.28);
  float dist = length(px - centre);
  vec3 c = uBg * 0.34;
  if (below < 0.0) {
    float up = -below / uCam.z;
    c += vec3(0.016, 0.022, 0.04) * (1.0 - smoothstep(0.0, 0.75, up));
    // Stars: still, sparse, gone toward the horizon.
    vec2 cell = floor(px / (26.0 * unit));
    float h = hash(cell);
    if (h > 0.93) {
      vec2 at = (cell + 0.15 + 0.7 * vec2(hash(cell + 7.1), hash(cell + 3.7))) * 26.0 * unit;
      float d = length(px - at);
      c += vec3(0.62, 0.68, 0.8) * (1.0 - smoothstep(0.2, 1.4 * unit, d)) * (h - 0.93) * 7.0 * smoothstep(0.08, 0.5, up);
    }
    // The sun: the input. It grows and brightens with what is played; slits cut its lower half.
    float disc = 1.0 - smoothstep(R - 1.0, R + 1.0, dist);
    float low = clamp((px.y - (centre.y - R)) / (R * 1.28), 0.0, 1.0);
    float slit = step(0.5, fract(pow(low, 1.6) * 11.0));
    float cut = mix(1.0, slit, smoothstep(0.38, 0.5, low));
    vec3 face = mix(sun * 1.05 + vec3(0.16), sun * vec3(0.35, 0.5, 0.95), low);
    // On an empty looper the resting sun is a faint disc, near the floor; with a loop it rests brighter.
    float rest = mix(0.08, 0.34, uGrid.z);
    c = mix(c, face, disc * cut * uInput.z * mix(rest, 1.0, level) * uFrame.w);
    // Its rim holds the shape while there is no loop and nothing is played.
    float rim = line(dist - R, 0.9 * unit) * (1.0 - low) * (1.0 - uGrid.z) * (1.0 - smoothstep(0.0, 0.35, level));
    c = mix(c, sun, rim * 0.5 * uInput.z * uFrame.w);
    // Its light on the air.
    float halo = exp(-max(dist - R, 0.0) / (uCam.y * (0.035 + 0.1 * level)));
    c += sun * halo * (1.0 - disc) * (0.035 + 0.3 * level) * uInput.z * uFrame.w;
    c += sun * exp(below / (2.2 * unit)) * (0.06 + 0.2 * level) * uInput.z;
    c += sun * exp(below / (30.0 * unit)) * 0.03;
  } else {
    float z = uCam.w / max(below, 0.5);
    float X = (px.x - cx) * z / uCam2.x; // road units
    float scale = uCam2.x / z;           // px per road unit here
    float fog = 1.0 - smoothstep(1.6, uCam2.y * 1.15, z);
    float road = 1.0 - smoothstep(1.0, 1.0 + 2.0 / scale, abs(X));
    c += vec3(0.008, 0.011, 0.019) * road * (0.35 + 0.65 * fog);
    // The sun's reflection down the middle of the road.
    float shine = exp(-abs(px.x - cx) / (R * 0.75)) * exp(-below / (uCam.y * 0.13));
    c += sun * shine * (0.015 + 0.17 * level) * uInput.z * uFrame.w;
    int lane = int(clamp(floor((X + 1.0) * ${(LANES / 2).toFixed(1)}), 0.0, ${(LANES - 1).toFixed(1)}));
    vec4 tint = uTint[lane];
    vec4 st = uState[lane];
    float mid = -1.0 + (float(lane) + 0.5) * ${LANE_PITCH.toFixed(4)};
    float edge = (abs(X - mid) - ${(LANE_PITCH / 2).toFixed(4)}) * scale;
    // Lane edges; the selected lane's two are warm white.
    float sel = line((X - (-1.0 + uFrame.y * ${LANE_PITCH.toFixed(4)})) * scale, 1.6 * unit)
      + line((X - (-1.0 + (uFrame.y + 1.0) * ${LANE_PITCH.toFixed(4)})) * scale, 1.6 * unit);
    c += vec3(0.55, 0.65, 0.85) * line(edge, 0.7 * unit) * road * 0.13 * fog;
    // Strongest where the lane is heard, and quieter before there is a loop.
    c = mix(c, uWarm, clamp(sel, 0.0, 1.0) * (1.0 - smoothstep(1.2, 4.2, z)) * mix(0.42, 0.68, uGrid.z));
    // The lane under its own light, strongest at the now line.
    float near = exp(-abs(z - 1.0) * 1.7);
    float inside = 1.0 - smoothstep(-3.0 * unit, 0.0, edge);
    c += tint.rgb * tint.a * inside * road * (0.014 + 0.055 * near);
    // A take just closed: its wave of light, running down the lane.
    vec4 shut = uClose[lane];
    float ahead = (z - 1.0) / (uCam2.y - 1.0) * (1.0 - uCam2.z); // loops ahead of now
    float band = (ahead - shut.x) * (ahead > shut.x ? 60.0 : 14.0); // a sharp front, a soft tail
    c += (tint.rgb * 0.8 + 0.2) * exp(-abs(band)) * shut.y * inside * road * 0.5;
    // Beats of the loop travel the road toward the now line; a bar's first is brighter. With no loop
    // yet the road is quiet. A lane with a take in flight has the take's own span on it, travelling as its
    // ridges do: away from the now line, beat k of the span st.x - k / beats ahead.
    if (uGrid.z > 0.5 && uInput.w > 0.5) {
      float beats = uInput.w * max(st.y, 1.0);
      float at = st.y > 0.5 ? st.x : uFrame.x;
      float way = st.y > 0.5 ? -1.0 : 1.0; // the span's positions per loop ahead
      float beat = (at + way * ahead) * beats;
      float k = floor(beat + 0.5);
      float dz = (way * (k / beats - at) - ahead) * (uCam2.y - 1.0) / (1.0 - uCam2.z);
      float dpx = dz * uCam.w / (z * z);
      bool bar = mod(k + 0.5, uGrid.x) < 1.0;
      float soft = 1.0 - smoothstep(2.0, uCam2.y, z);
      c += vec3(0.55, 0.65, 0.85) * line(dpx, (bar ? 1.1 : 0.55) * unit) * road * soft * (bar ? 0.2 : 0.075);
    }
    // The ground beside the road: lines running into the vanishing point.
    float off = 1.0 - road;
    float gx = abs(fract(X * 2.5 + 0.5) - 0.5) / 2.5 * scale;
    c += vec3(0.25, 0.32, 0.6) * line(gx, 0.45 * unit) * off * fog * 0.075;
    // A refused press flashes its lane.
    c += uWarm * st.w * inside * road * 0.12;
    c += sun * exp(-below / (2.0 * unit)) * 0.08 * uInput.z;
  }
  color = vec4(c, 1.0);
}`;

const BLADE_V = `${HEAD}
uniform sampler2D uPeaks;
uniform vec4 uTint[${LANES}];
uniform vec4 uWake[${LANES}];
uniform vec4 uState[${LANES}];
uniform vec4 uClose[${LANES}];
uniform float uMirror;
out vec3 vColor;
out vec4 vFace; // across -1..1, up 0..1, fog, hit
out float vPx;  // px below the crest
// The loop's envelope at column c of this lane (peak, body), the loop closing on itself.
vec2 at(int c, int lane) {
  return texelFetch(uPeaks, ivec2((c + ${COLUMNS}) % ${COLUMNS}, lane), 0).rg;
}
void main() {
  int n = gl_InstanceID;
  int lane = n % ${LANES};
  int k = (n / ${LANES}) % ${SLATS};
  int copy = n / ${LANES * SLATS};
  // A strip along the ridge: a foot and a crest vertex at each of its points.
  int j = gl_VertexID / 2;
  int first = k * ${SUB};
  int c = first + j;
  vec2 here = (at(c - 1, lane) + 2.0 * at(c, lane) + at(c + 1, lane)) * 0.25;
  // The slice's own level, from four of its points: it sets the ridge's width.
  float level = max(max(at(first + ${SUB >> 3}, lane).g, at(first + ${(3 * SUB) >> 3}, lane).g), max(at(first + ${(5 * SUB) >> 3}, lane).g, at(first + ${(7 * SUB) >> 3}, lane).g));
  vec4 st = uState[lane];
  float pos = (float(k) + 0.5) / ${SLATS.toFixed(1)};
  float wake = uCam2.z;
  float d; // loops ahead of the now line
  float shown = 1.0;
  if (st.y > 0.5) {
    // A take in flight: what is written runs from the now line away down the road, on the grid's scale.
    float age = st.x - pos;
    d = age;
    shown = step(0.0, age) * (copy == 0 ? 1.0 : 0.0);
  } else {
    d = fract(pos - uFrame.x + wake) - wake + float(copy);
  }
  float Z = 1.0 + d * (uCam2.y - 1.0) / (1.0 - wake);
  float u = float(j) / ${SUB.toFixed(1)} * 2.0 - 1.0; // across the ridge, -1..1
  float up = float(gl_VertexID % 2);
  bool past = d < 0.0 && st.y < 0.5;
  // The ridge being heard stands up and lights.
  float near = st.y > 0.5 ? 1.0 - smoothstep(0.0, 0.02, st.x - pos) : exp(-abs(d) * 130.0);
  // The wave of a take just closed lifts and lights the ridges it passes.
  float shut = exp(-abs(d - uClose[lane].x) * 22.0) * uClose[lane].y;
  float hit = max(near * uWake[lane].a, shut);
  float halfW = ${LANE_HALF.toFixed(4)} * (0.5 + 0.5 * pow(level, 0.5));
  // The crest: the envelope across the slice, drawn down to the road at both ends.
  float u2 = u * u;
  float shoulder = pow(max(1.0 - u2 * u2, 0.0), 0.8);
  float a = pow(mix(here.g, here.r, 0.6), 0.9);
  float tall = uCam2.w * (0.02 + 0.98 * a * (0.35 + 0.65 * a)) * shoulder * (1.0 + 0.3 * hit);
  float X = -1.0 + (float(lane) + 0.5) * ${LANE_PITCH.toFixed(4)} + u * halfW;
  float h = up * tall;
  float live = step(0.004, level) * shown * step(0.4, Z);
  // Screen px from the camera: x about the centre, y down from the horizon.
  float sx = X * uCam2.x;
  float sy = uCam.w - uMirror * h * uCam2.x;
  float cw = max(Z, 0.05);
  vec2 ndc = vec2(sx / (cw * uCam.x * 0.5), 1.0 - 2.0 * (uCam.z * cw + sy) / (uCam.y * cw));
  // Nearer ridges win the depth test.
  float depth = clamp(Z / (uCam2.y * 2.4), 0.0, 1.0) * 2.0 - 1.0;
  gl_Position = live > 0.5 ? vec4(ndc * cw, depth * cw, cw) : vec4(2.0, 2.0, 2.0, 1.0);
  vec3 base = uTint[lane].rgb * uTint[lane].a;
  // What has just passed carries the capture's colour: amber while a lane overdubs, over the stretch it
  // has written (st.x loops back from the now line).
  float fresh = past ? 1.0 : smoothstep(0.9, 0.99, d - float(copy)) * (copy == 0 ? 1.0 : 0.0);
  fresh *= step(past ? -d : 1.0 - d, st.x);
  base = mix(base, uWake[lane].rgb * uTint[lane].a, st.y > 0.5 ? 0.0 : fresh);
  if (past) base *= 0.78;
  vColor = base * (1.0 + 0.25 * max(here.r - here.g, 0.0)) + vec3(st.w * 0.25);
  vFace = vec4(u, up, 1.0 - smoothstep(2.6, uCam2.y * 1.7, Z), hit);
  vPx = (1.0 - up) * tall * uCam2.x / cw;
}`;

// A ridge: a dark glass slab, its crest drawn as a line of light.
const BLADE_F = `#version 300 es
precision highp float;
uniform float uMirror;
uniform vec4 uCam;
uniform vec4 uFrame;
uniform vec3 uBg;
in vec3 vColor;
in vec4 vFace;
in float vPx;
out vec4 color;
void main() {
  float unit = uCam.y / 900.0;
  float fog = vFace.z;
  float hit = vFace.w;
  float edge = 1.0 - smoothstep(1.2 * unit, 2.9 * unit, vPx);
  float rise = vFace.y;
  float ends = 1.0 - smoothstep(0.82, 1.0, abs(vFace.x));
  float body = 0.05 + 0.46 * rise * rise * rise + 0.3 * hit * rise;
  vec3 lit = vColor + (vColor * 0.5 + vec3(0.45)) * hit;
  vec3 c = mix(vColor * body, lit * 1.12, edge * (0.25 + 0.75 * ends)) * uFrame.w;
  if (uMirror < 0.0) {
    // The road's reflection: faint, fading away from the ridge's foot.
    color = vec4(c, (0.07 + 0.2 * edge) * (1.0 - rise * 0.7) * fog);
  } else {
    color = vec4(mix(uBg * 0.3, c, fog), 1.0);
  }
}`;

// Bloom: the scene at a quarter, its bright part blurred in two passes, added back.
const BLUR = `#version 300 es
precision mediump float;
uniform sampler2D uTex;
uniform vec4 uStep; // texel step x y, bright-pass floor, unused
uniform vec2 uSize;
out vec4 color;
void main() {
  vec2 uv = gl_FragCoord.xy / uSize;
  vec3 sum = vec3(0.0);
  float total = 0.0;
  for (int i = -5; i <= 5; i++) {
    float w = exp(-float(i * i) / 12.0);
    vec3 c = texture(uTex, uv + uStep.xy * float(i)).rgb;
    if (uStep.z > 0.0) {
      float top = max(c.r, max(c.g, c.b));
      c *= smoothstep(uStep.z, uStep.z + 0.3, top);
    }
    sum += c * w;
    total += w;
  }
  color = vec4(sum / total, 1.0);
}`;

const FINAL = `#version 300 es
precision highp float;
uniform sampler2D uTex;
uniform sampler2D uNear;
uniform sampler2D uWide;
uniform vec2 uSize;
uniform vec4 uCam;
uniform vec4 uCam2;
uniform vec4 uFrame;
uniform vec4 uState[${LANES}];
uniform vec4 uTint[${LANES}];
uniform vec3 uWarm;
uniform vec4 uGrid;
out vec4 color;
void main() {
  vec2 uv = gl_FragCoord.xy / uSize;
  vec3 c = texture(uTex, uv).rgb;
  vec3 glow = texture(uNear, uv).rgb * 0.5 + texture(uWide, uv).rgb * 0.55;
  c = 1.0 - (1.0 - c) * (1.0 - glow * 0.8);
  // The now line, over the ridges: warm white, flaring on the beat; a lane waiting to record paints
  // its own stretch in the wait's colour.
  float unit = uSize.y / 900.0;
  float nl = uSize.y - gl_FragCoord.y - (uCam.z + uCam.w);
  float X = (gl_FragCoord.x - uSize.x * 0.5) / uCam2.x;
  if (abs(X) < 1.0) {
    int lane = int(clamp(floor((X + 1.0) * ${(LANES / 2).toFixed(1)}), 0.0, ${(LANES - 1).toFixed(1)}));
    float wait = uState[lane].z;
    float inLane = smoothstep(0.0, 0.02, ${(LANE_PITCH / 2).toFixed(4)} - abs(X - (-1.0 + (float(lane) + 0.5) * ${LANE_PITCH.toFixed(4)})));
    float flare = uFrame.z;
    // With no loop yet the line is quiet, as the road is; a beat or a wait lights it as ever.
    float lit = mix(0.14, 0.5, uGrid.z);
    vec3 now = mix(uWarm, uTint[lane].rgb, clamp(wait * 2.0, 0.0, 1.0) * inLane);
    float w = (0.8 + 0.9 * flare + 1.4 * wait * inLane) * unit;
    float core = 1.0 - smoothstep(w - 0.7, w + 0.7, abs(nl));
    float ends = 1.0 - smoothstep(0.93, 1.0, abs(X));
    c = mix(c, now, core * ends * (lit + (0.95 - lit) * max(flare, wait * inLane)));
    c += now * exp(-abs(nl) / (11.0 * unit)) * ends * (0.03 + 0.09 * flare + 0.22 * wait * inLane);
  }
  vec2 q = uv - 0.5;
  c *= 1.0 - 0.42 * smoothstep(0.34, 0.76, length(q * vec2(1.0, 0.85)));
  // A grain of noise under one step, so the dark gradients do not band.
  c += (fract(sin(dot(gl_FragCoord.xy, vec2(12.9898, 78.233))) * 43758.5453) - 0.5) / 255.0;
  color = vec4(c, 1.0);
}`;

interface Target {
  fb: WebGLFramebuffer;
  tex: WebGLTexture;
  w: number;
  h: number;
}

interface Program {
  p: WebGLProgram;
  at: (name: string) => WebGLUniformLocation | null;
}

export interface HorizonGL {
  readonly canvas: HTMLCanvasElement;
  /** From here on the cheap picture (`soft` above); the look lays out again after it. */
  soften(): void;
  /** Size the picture for a stage of `dw` x `dh` device px; returns its camera. */
  resize(cam: Camera): void;
  /** The scale from device px to the picture's own px. */
  scaleFor(dw: number, dh: number): number;
  /** One lane's ridges: `COLUMNS` pairs of peak and body level, as bytes. */
  upload(lane: number, row: Uint8Array): void;
  /** Is there a picture to be had? Not while the context is lost (it draws again once the browser restores
   * it) and not after a restore whose shaders did not build. */
  ready(): boolean;
  /** `calm`: reduced motion, without the reflections and the far repeat. */
  draw(u: HorizonUniforms, calm: boolean): void;
  dispose(): void;
}

export interface HorizonColours {
  bg: string;
  cyan: string;
  rec: string;
  warm: string;
}

/** `#rrggbb` as three floats at `to[at..]`. */
export function rgbInto(hex: string, to: Float32Array, at: number): void {
  const m = /^#([0-9a-f]{6})$/i.exec(hex);
  const n = m ? parseInt(m[1], 16) : 0x808080;
  to[at] = (n >> 16) / 255;
  to[at + 1] = ((n >> 8) & 255) / 255;
  to[at + 2] = (n & 255) / 255;
}

/** Null where WebGL2 is not to be had or the shaders do not build; the look then draws its flat parts alone. */
export function createHorizonGL(colours: HorizonColours): HorizonGL | null {
  const canvas = document.createElement('canvas');
  const found = canvas.getContext('webgl2', { alpha: false, antialias: false, depth: false, stencil: false, powerPreference: 'high-performance' });
  if (!found) return null;
  const gl: WebGL2RenderingContext = found;

  const bg = new Float32Array(3);
  const cyan = new Float32Array(3);
  const rec = new Float32Array(3);
  const warm = new Float32Array(3);
  rgbInto(colours.bg, bg, 0);
  rgbInto(colours.cyan, cyan, 0);
  rgbInto(colours.rec, rec, 0);
  rgbInto(colours.warm, warm, 0);

  const cam1 = new Float32Array(4);
  const cam2 = new Float32Array(4);
  const stepv = new Float32Array(4);
  const size = new Float32Array(2);
  const peakRows = new Uint8Array(COLUMNS * 2 * LANES);

  let back: Program;
  let blade: Program;
  let blur: Program;
  let final: Program;
  let vao: WebGLVertexArrayObject | null = null;
  let peaksTex: WebGLTexture | null = null;
  let msaa: WebGLFramebuffer;
  let msaaColor: WebGLRenderbuffer;
  let msaaDepth: WebGLRenderbuffer;
  let scene: Target;
  let near: Target;
  let nearPing: Target;
  let wide: Target;
  let widePing: Target;
  let sized = false;
  let soft = false;
  let lost = false;
  let broken = false;
  let width = 1;
  let height = 1;
  const where = new Map<string, WebGLUniformLocation | null>();

  function compile(type: number, source: string): WebGLShader {
    const s = gl.createShader(type) as WebGLShader;
    gl.shaderSource(s, source);
    gl.compileShader(s);
    if (!gl.getShaderParameter(s, gl.COMPILE_STATUS) && !gl.isContextLost()) {
      broken = true;
      console.warn(`[stage] horizon shader: ${gl.getShaderInfoLog(s)}`);
    }
    return s;
  }

  function program(name: string, vs: string, fs: string): Program {
    const p = gl.createProgram() as WebGLProgram;
    const a = compile(gl.VERTEX_SHADER, vs);
    const b = compile(gl.FRAGMENT_SHADER, fs);
    gl.attachShader(p, a);
    gl.attachShader(p, b);
    gl.linkProgram(p);
    gl.deleteShader(a);
    gl.deleteShader(b);
    if (!gl.getProgramParameter(p, gl.LINK_STATUS) && !gl.isContextLost()) {
      broken = true;
      console.warn(`[stage] horizon ${name}: ${gl.getProgramInfoLog(p)}`);
    }
    // Looked up once a name: a frame reads them out of the map.
    return {
      p,
      at: (u) => {
        const key = `${name}.${u}`;
        let loc = where.get(key);
        if (loc === undefined) {
          loc = gl.getUniformLocation(p, u);
          where.set(key, loc);
        }
        return loc;
      },
    };
  }

  /** Every uniform's location, by program, resolved at build so a frame makes no string. */
  const U: Record<string, WebGLUniformLocation | null> = {};

  function texture(w: number, h: number, format: number, filter: number): WebGLTexture {
    const t = gl.createTexture() as WebGLTexture;
    gl.bindTexture(gl.TEXTURE_2D, t);
    gl.texStorage2D(gl.TEXTURE_2D, 1, format, w, h);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, filter);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, filter);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
    return t;
  }

  function target(w: number, h: number): Target {
    const tex = texture(w, h, gl.RGBA8, gl.LINEAR);
    const fb = gl.createFramebuffer() as WebGLFramebuffer;
    gl.bindFramebuffer(gl.FRAMEBUFFER, fb);
    gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, tex, 0);
    return { fb, tex, w, h };
  }

  function build(): void {
    where.clear();
    broken = false;
    sized = false;
    vao = peaksTex = null;
    back = program('back', QUAD, BACK);
    blade = program('blade', BLADE_V, BLADE_F);
    blur = program('blur', QUAD, BLUR);
    final = program('final', QUAD, FINAL);
    if (broken) return;
    const names: [string, Program, string[]][] = [
      ['back', back, ['uCam', 'uCam2', 'uFrame', 'uGrid', 'uInput', 'uTint', 'uState', 'uClose', 'uBg', 'uCyan', 'uRec', 'uWarm']],
      ['blade', blade, ['uCam', 'uCam2', 'uFrame', 'uPeaks', 'uTint', 'uWake', 'uState', 'uClose', 'uMirror', 'uBg']],
      ['blur', blur, ['uTex', 'uStep', 'uSize']],
      ['final', final, ['uTex', 'uNear', 'uWide', 'uSize', 'uCam', 'uCam2', 'uFrame', 'uGrid', 'uState', 'uTint', 'uWarm']],
    ];
    for (const [name, p, list] of names) for (const u of list) U[`${name}.${u}`] = p.at(u);
    vao = gl.createVertexArray() as WebGLVertexArrayObject;
    peaksTex = texture(COLUMNS, LANES, gl.RG8, gl.NEAREST);
    gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1);
    gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, COLUMNS, LANES, gl.RG, gl.UNSIGNED_BYTE, peakRows);
  }

  function free(): void {
    if (!sized) return;
    for (const t of [scene, near, nearPing, wide, widePing]) {
      gl.deleteFramebuffer(t.fb);
      gl.deleteTexture(t.tex);
    }
    gl.deleteFramebuffer(msaa);
    gl.deleteRenderbuffer(msaaColor);
    gl.deleteRenderbuffer(msaaDepth);
    sized = false;
  }

  function allocate(): void {
    free();
    canvas.width = width;
    canvas.height = height;
    const samples = Math.min(4, gl.getParameter(gl.MAX_SAMPLES) as number);
    msaa = gl.createFramebuffer() as WebGLFramebuffer;
    msaaColor = gl.createRenderbuffer() as WebGLRenderbuffer;
    msaaDepth = gl.createRenderbuffer() as WebGLRenderbuffer;
    gl.bindRenderbuffer(gl.RENDERBUFFER, msaaColor);
    gl.renderbufferStorageMultisample(gl.RENDERBUFFER, samples, gl.RGBA8, width, height);
    gl.bindRenderbuffer(gl.RENDERBUFFER, msaaDepth);
    gl.renderbufferStorageMultisample(gl.RENDERBUFFER, samples, gl.DEPTH_COMPONENT24, width, height);
    gl.bindFramebuffer(gl.FRAMEBUFFER, msaa);
    gl.framebufferRenderbuffer(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.RENDERBUFFER, msaaColor);
    gl.framebufferRenderbuffer(gl.FRAMEBUFFER, gl.DEPTH_ATTACHMENT, gl.RENDERBUFFER, msaaDepth);
    scene = target(width, height);
    near = target(Math.max(1, width >> 2), Math.max(1, height >> 2));
    nearPing = target(near.w, near.h);
    wide = target(Math.max(1, width >> 3), Math.max(1, height >> 3));
    widePing = target(wide.w, wide.h);
    sized = true;
  }

  function blurPass(from: Target, to: Target, dx: number, dy: number, floor: number): void {
    gl.bindFramebuffer(gl.FRAMEBUFFER, to.fb);
    gl.viewport(0, 0, to.w, to.h);
    gl.bindTexture(gl.TEXTURE_2D, from.tex);
    stepv[0] = dx / to.w;
    stepv[1] = dy / to.h;
    stepv[2] = floor;
    size[0] = to.w;
    size[1] = to.h;
    gl.uniform4fv(U['blur.uStep'], stepv);
    gl.uniform2fv(U['blur.uSize'], size);
    gl.drawArrays(gl.TRIANGLES, 0, 3);
  }

  const onLost = (e: Event): void => {
    e.preventDefault();
    lost = true;
    sized = false;
  };
  const onRestored = (): void => {
    lost = false;
    build();
    if (broken) release();
  };
  /** Everything this made, and the context itself: a browser keeps some sixteen, and drops its own copy late. */
  function release(): void {
    canvas.removeEventListener('webglcontextlost', onLost);
    canvas.removeEventListener('webglcontextrestored', onRestored);
    free();
    for (const { p } of [back, blade, blur, final]) gl.deleteProgram(p);
    gl.deleteVertexArray(vao);
    gl.deleteTexture(peaksTex);
    gl.getExtension('WEBGL_lose_context')?.loseContext();
    canvas.width = canvas.height = 0;
  }

  canvas.addEventListener('webglcontextlost', onLost);
  canvas.addEventListener('webglcontextrestored', onRestored);
  build();
  if (broken) {
    release();
    return null;
  }
  // The context is lost a moment before its event says so.
  const ready = (): boolean => !lost && !broken && !gl.isContextLost();

  return {
    canvas,
    soften() {
      soft = true;
    },
    scaleFor: (dw, dh) => Math.min(1, (soft ? SOFT_SIDE : MAX_SIDE) / Math.max(dw, dh)),
    resize(cam) {
      width = cam.w;
      height = cam.h;
      cam1[0] = cam.w;
      cam1[1] = cam.h;
      cam1[2] = cam.hy;
      cam1[3] = cam.drop;
      cam2[0] = cam.half;
      cam2[1] = Z_FAR;
      cam2[2] = WAKE;
      cam2[3] = TALL;
      if (ready()) allocate();
    },
    upload(lane, row) {
      peakRows.set(row, lane * COLUMNS * 2);
      if (!ready()) return;
      gl.activeTexture(gl.TEXTURE0);
      gl.bindTexture(gl.TEXTURE_2D, peaksTex);
      gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, lane, COLUMNS, 1, gl.RG, gl.UNSIGNED_BYTE, row);
    },
    ready,
    draw(u, calm) {
      if (!ready()) return;
      if (!sized) allocate();
      gl.bindVertexArray(vao);
      gl.bindFramebuffer(gl.FRAMEBUFFER, msaa);
      gl.viewport(0, 0, width, height);
      gl.disable(gl.DEPTH_TEST);
      gl.disable(gl.BLEND);
      gl.useProgram(back.p);
      gl.uniform4fv(U['back.uCam'], cam1);
      gl.uniform4fv(U['back.uCam2'], cam2);
      gl.uniform4fv(U['back.uFrame'], u.frame);
      gl.uniform4fv(U['back.uGrid'], u.grid);
      gl.uniform4fv(U['back.uInput'], u.input);
      gl.uniform4fv(U['back.uTint'], u.tint);
      gl.uniform4fv(U['back.uState'], u.state);
      gl.uniform4fv(U['back.uClose'], u.close);
      gl.uniform3fv(U['back.uBg'], bg);
      gl.uniform3fv(U['back.uCyan'], cyan);
      gl.uniform3fv(U['back.uRec'], rec);
      gl.uniform3fv(U['back.uWarm'], warm);
      gl.drawArrays(gl.TRIANGLES, 0, 3);

      gl.useProgram(blade.p);
      gl.activeTexture(gl.TEXTURE0);
      gl.bindTexture(gl.TEXTURE_2D, peaksTex);
      gl.uniform1i(U['blade.uPeaks'], 0);
      gl.uniform4fv(U['blade.uCam'], cam1);
      gl.uniform4fv(U['blade.uCam2'], cam2);
      gl.uniform4fv(U['blade.uFrame'], u.frame);
      gl.uniform4fv(U['blade.uTint'], u.tint);
      gl.uniform4fv(U['blade.uWake'], u.wake);
      gl.uniform4fv(U['blade.uState'], u.state);
      gl.uniform4fv(U['blade.uClose'], u.close);
      gl.uniform3fv(U['blade.uBg'], bg);
      // The reflections, blended on the road, then the blades themselves under a depth test.
      const plain = soft || calm;
      if (!plain) {
        gl.enable(gl.BLEND);
        gl.blendFunc(gl.SRC_ALPHA, gl.ONE_MINUS_SRC_ALPHA);
        gl.uniform1f(U['blade.uMirror'], -1);
        gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, (SUB + 1) * 2, LANES * SLATS);
        gl.disable(gl.BLEND);
      }
      gl.enable(gl.DEPTH_TEST);
      gl.clear(gl.DEPTH_BUFFER_BIT);
      gl.uniform1f(U['blade.uMirror'], 1);
      gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, (SUB + 1) * 2, LANES * SLATS * (plain ? 1 : COPIES));
      gl.disable(gl.DEPTH_TEST);

      gl.bindFramebuffer(gl.READ_FRAMEBUFFER, msaa);
      gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER, scene.fb);
      gl.blitFramebuffer(0, 0, width, height, 0, 0, width, height, gl.COLOR_BUFFER_BIT, gl.NEAREST);

      gl.useProgram(blur.p);
      gl.uniform1i(U['blur.uTex'], 0);
      blurPass(scene, nearPing, 1, 0, 0.42);
      blurPass(nearPing, near, 0, 1, 0);
      blurPass(near, widePing, 1.4, 0, 0);
      blurPass(widePing, wide, 0, 1.4, 0);

      gl.bindFramebuffer(gl.FRAMEBUFFER, null);
      gl.viewport(0, 0, width, height);
      gl.useProgram(final.p);
      gl.activeTexture(gl.TEXTURE1);
      gl.bindTexture(gl.TEXTURE_2D, near.tex);
      gl.activeTexture(gl.TEXTURE2);
      gl.bindTexture(gl.TEXTURE_2D, wide.tex);
      gl.activeTexture(gl.TEXTURE0);
      gl.bindTexture(gl.TEXTURE_2D, scene.tex);
      gl.uniform1i(U['final.uTex'], 0);
      gl.uniform1i(U['final.uNear'], 1);
      gl.uniform1i(U['final.uWide'], 2);
      size[0] = width;
      size[1] = height;
      gl.uniform2fv(U['final.uSize'], size);
      gl.uniform4fv(U['final.uCam'], cam1);
      gl.uniform4fv(U['final.uCam2'], cam2);
      gl.uniform4fv(U['final.uFrame'], u.frame);
      gl.uniform4fv(U['final.uGrid'], u.grid);
      gl.uniform4fv(U['final.uState'], u.state);
      gl.uniform4fv(U['final.uTint'], u.tint);
      gl.uniform3fv(U['final.uWarm'], warm);
      gl.drawArrays(gl.TRIANGLES, 0, 3);
    },
    dispose: release,
  };
}
