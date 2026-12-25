import { feed } from './stage-feed';
import { rgbInto } from './horizon-gl';
import { orbit } from './orbit';
import { hearSound, resetSound, sound, type Sound } from './stage-sound';
import { clamp, light, type StageViewDef, type Surface, type ViewDraw } from './visual';

/**
 * OWNS: what the picture looks share: one raymarched form each (FOLD, FERRO) that dances to the loops.
 * A look is a fragment shader and a `step` that turns `sound` into the shader's numbers (`U`); this module
 * holds the WebGL2 canvas the stage blits, the bloom, the tone curve and the resolution. The pictures draw no
 * lanes, so they have no lane to press: the HUD's chips carry every lane's state. Where there is no GL to be
 * had (none in the browser, a shader that does not build, a lost context) the look shows ORBIT.
 *
 * The picture is as sharp as the machine holds: it starts at `MAX_PIXELS`, steps down while the stage misses
 * frames, and steps back where that did not help (a 30 Hz display, a busy page) or was long ago. Where a frame
 * holds the page itself (WebGL drawn in software) the whole picture is small and takes a tenth of the page's time.
 */
export interface Picture {
  id: string;
  name: string;
  /** The shader's own part: it reads `U[size]`, `uRes` and the palette, and sets `o` (linear light). */
  frag: string;
  /** vec4s in `U`. */
  size: number;
  /** March this share of the picture's side: a soft form needs no more. */
  share?: number;
  /** Make the look's own texture, bound to `TEXTURE_3D` on unit 1 (`uNoise`). */
  texture?: (gl: WebGL2RenderingContext) => WebGLTexture;
  /** `rgb`: the state colours, three numbers each from `PLAY`, `DUB`, `REC` and `INPUT`. */
  create(): (s: Sound, u: Float32Array, rgb: Float32Array) => void;
}

const MAX_SIDE = 2048; // a browser that resists fingerprinting grants no more
const SOFT_SIDE = 480; // the same on software GL
const MAX_PIXELS = 2.1e6;
const MIN_SCALE = 0.2;
const SLOW_MS = 19; // a mean frame over this is a missed 60
const HELD_MS = 16; // a draw that holds the page this long is software GL
const STUCK_MS = 100;
const AGAIN = 60; // half seconds of full pace before a sharper picture is tried again, twice as many each time
const LEVELS = 5;

const VERT = `#version 300 es
out vec2 vUv;
void main() {
  vUv = vec2(float((gl_VertexID << 1) & 2), float(gl_VertexID & 2));
  gl_Position = vec4(vUv * 2.0 - 1.0, 0.0, 1.0);
}`;

const HEAD = `#version 300 es
precision highp float;
precision highp sampler3D;
in vec2 vUv; out vec4 o;
`;

/** What the forms are made with: hashes, gradient noise, smooth minimum, a dither pattern. */
const COMMON = `
#define PI 3.14159265359
#define TAU 6.28318530718
uniform vec2 uRes; uniform vec3 uFloor, uWarm, uAccent;
float sat(float x) { return clamp(x, 0.0, 1.0); }
mat2 rot2(float a) { float c = cos(a), s = sin(a); return mat2(c, s, -s, c); }
float hash11(float p) { p = fract(p * 0.1031); p *= p + 33.33; p *= p + p; return fract(p); }
float hash12(vec2 p) { vec3 p3 = fract(vec3(p.xyx) * 0.1031); p3 += dot(p3, p3.yzx + 33.33); return fract((p3.x + p3.y) * p3.z); }
vec3 hash33(vec3 p3) { p3 = fract(p3 * vec3(0.1031, 0.1030, 0.0973)); p3 += dot(p3, p3.yxz + 33.33); return fract((p3.xxy + p3.yxx) * p3.zyx); }
float gnoise3(vec3 p) {
  vec3 i = floor(p), f = fract(p), u = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
  #define G(q) dot(hash33(i + q) * 2.0 - 1.0, f - q)
  float r = mix(mix(mix(G(vec3(0,0,0)), G(vec3(1,0,0)), u.x), mix(G(vec3(0,1,0)), G(vec3(1,1,0)), u.x), u.y),
                mix(mix(G(vec3(0,0,1)), G(vec3(1,0,1)), u.x), mix(G(vec3(0,1,1)), G(vec3(1,1,1)), u.x), u.y), u.z);
  #undef G
  return r * 1.6;
}
float smin(float a, float b, float k) { float h = max(k - abs(a - b), 0.0) / k; return min(a, b) - h * h * k * 0.25; }
float smax(float a, float b, float k) { return -smin(-a, -b, k); }
float ign(vec2 px) { return fract(52.9829189 * fract(dot(px, vec2(0.06711056, 0.00583715)))); }
`;

// The first pass weighs each group by its light (Karis), so one hot pixel cannot flare the whole bloom.
const DOWN = `${HEAD}
uniform sampler2D uSrc; uniform vec4 uStep;
vec3 s(float x, float y) { return texture(uSrc, vUv + vec2(x, y) * uStep.xy).rgb; }
vec4 g(vec3 a, vec3 b, vec3 c, vec3 d, float k) {
  vec3 m = (a + b + c + d) * 0.25;
  float w = uStep.z > 0.5 ? k / (1.0 + dot(m, vec3(0.2126, 0.7152, 0.0722))) : k;
  return vec4(m * w, w);
}
void main() {
  vec3 a = s(-2., 2.), b = s(0., 2.), c = s(2., 2.), d = s(-2., 0.), e = s(0., 0.), f = s(2., 0.), h = s(-2., -2.), i = s(0., -2.), j = s(2., -2.);
  vec4 r = g(s(-1., 1.), s(1., 1.), s(-1., -1.), s(1., -1.), 0.5) + g(a, b, d, e, 0.125) + g(b, c, e, f, 0.125) + g(d, e, h, i, 0.125) + g(e, f, i, j, 0.125);
  o = vec4(max(r.rgb / max(r.a, 1e-4), 0.0), 1.0);
}`;

const UP = `${HEAD}
uniform sampler2D uSrc; uniform vec4 uStep;
vec3 s(float x, float y) { return texture(uSrc, vUv + vec2(x, y) * uStep.xy).rgb; }
void main() {
  o = vec4((s(0., 0.) * 4.0 + (s(-1., 0.) + s(1., 0.) + s(0., -1.) + s(0., 1.)) * 2.0 + s(-1., -1.) + s(1., -1.) + s(-1., 1.) + s(1., 1.)) / 16.0, 1.0);
}`;

// `uStep`: a texel of the picture, the grain's seed, the light (the count-in's dim, a look's first moment).
const FINAL = `${HEAD}${COMMON}
uniform sampler2D uSrc, uBloom; uniform vec4 uStep;
void main() {
  // Four near taps average the march's dither away.
  vec2 d = uStep.xy * 0.3, e = uStep.xy * 0.1;
  vec3 c = (texture(uSrc, vUv + vec2(d.x, e.y)).rgb + texture(uSrc, vUv + vec2(-e.x, d.y)).rgb
    + texture(uSrc, vUv + vec2(-d.x, -e.y)).rgb + texture(uSrc, vUv + vec2(e.x, -d.y)).rgb) * 0.25;
  c = 1.0 - exp(-max(mix(uFloor * 0.4, c + texture(uBloom, vUv).rgb * ${(0.06 / LEVELS).toFixed(4)}, uStep.w), 0.0));
  vec3 s = mix(c * 12.92, 1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055, step(0.0031308, c));
  s += (hash12(floor(gl_FragCoord.xy) + uStep.z * vec2(17.13, 31.71)) - 0.5) * 0.024;
  vec2 a = vec2(uRes.x / uRes.y, 1.0);
  s *= 1.0 - 0.2 * smoothstep(0.45, 1.05, length((vUv - 0.5) * a) / length(a * 0.5));
  o = vec4(s + (ign(gl_FragCoord.xy + uStep.z * 5.588) - 0.5) / 255.0, 1.0);
}`;

interface Program {
  p: WebGLProgram;
  at: Record<string, WebGLUniformLocation | null>;
}
interface Target {
  fb: WebGLFramebuffer | null;
  tex: WebGLTexture | null;
  /** Its size, and one texel (`uStep`: x, y, then two of the pass's own). */
  size: Float32Array;
  step: Float32Array;
}

const UNIFORMS = ['uRes', 'uFloor', 'uWarm', 'uAccent', 'uNoise', 'uSrc', 'uBloom', 'uStep', 'U'];
/** The sound's colour: red while a lane records, amber over an overdub, green for loops, cyan for the live input alone. */
export const PLAY = 0;
export const DUB = 3;
export const REC = 6;
export const INPUT = 9;

function createPicture(def: Picture): ViewDraw {
  const canvas = document.createElement('canvas');
  const got = canvas.getContext('webgl2', { alpha: false, antialias: false, depth: false, stencil: false, powerPreference: 'high-performance' });
  if (!got) {
    console.warn(`[stage] WebGL2 unavailable; ${def.name} shows ORBIT`);
    return orbit.create();
  }
  const gl: WebGL2RenderingContext = got;
  const u = new Float32Array(def.size * 4);
  const step = def.create();
  const rgb = new Float32Array(12);
  const accent = new Float32Array(3);
  const floor = new Float32Array(3);
  const warm = new Float32Array(3);
  const full: Target = { fb: null, tex: null, size: new Float32Array(2), step: new Float32Array(4) };
  let programs: Program[] = [];
  let targets: Target[] = [];
  /** The sizes the targets were made for: 0 asks for new ones. */
  let made = 0;
  // Doubles in one object: a fractional `let` is boxed again on every store.
  const m = { last: 0.5, free: 0.5, scale: 1.5, light: 0.5, sum: 0.5, from: 1.5, before: 0.5 };
  let frames = 0;
  /** Half seconds in a row that missed frames; steps down since `from`; half seconds at full pace; draws in a row
   * that held the page. */
  let slow = 0;
  let steps = 0;
  let good = 0;
  let wait = AGAIN;
  let held = 0;
  let soft = false;
  let linked = false;
  let broken = false;
  let plain: ViewDraw | null = null;

  function program(frag: string): Program {
    const p = gl.createProgram();
    for (const [type, source] of [[gl.VERTEX_SHADER, VERT], [gl.FRAGMENT_SHADER, frag]] as const) {
      const s = gl.createShader(type) as WebGLShader;
      gl.shaderSource(s, source);
      gl.compileShader(s);
      gl.attachShader(p, s);
      gl.deleteShader(s);
    }
    gl.linkProgram(p);
    return { p, at: {} };
  }

  function build(): void {
    made = 0;
    m.light = 0;
    linked = broken = false;
    programs = [`${HEAD}${COMMON}uniform vec4 U[${def.size}];\n${def.frag}`, DOWN, UP, FINAL].map(program);
    gl.bindVertexArray(gl.createVertexArray());
    gl.activeTexture(gl.TEXTURE1);
    if (def.texture) gl.bindTexture(gl.TEXTURE_3D, def.texture(gl));
  }

  /** Take the programs once they are linked: asked without waiting where the browser can say, so a long build
   * holds nothing up. */
  function link(): void {
    const later = gl.getExtension('KHR_parallel_shader_compile');
    if (later && !programs.every(({ p }) => gl.getProgramParameter(p, later.COMPLETION_STATUS_KHR))) return;
    for (const { p, at } of programs) {
      if (!gl.getProgramParameter(p, gl.LINK_STATUS)) {
        if (gl.isContextLost()) return;
        console.warn(`[stage] ${def.id}: ${gl.getProgramInfoLog(p)} ${(gl.getAttachedShaders(p) ?? []).map((s) => gl.getShaderInfoLog(s)).join(' ')}`);
        broken = true;
        return;
      }
      for (const name of UNIFORMS) at[name] = gl.getUniformLocation(p, name);
      gl.useProgram(p);
      gl.uniform1i(at.uBloom, 1);
      gl.uniform1i(at.uNoise, 1);
    }
    linked = true;
  }

  function target(w: number, h: number, float: boolean): Target {
    const t: Target = { fb: gl.createFramebuffer(), tex: gl.createTexture(), size: new Float32Array([w, h]), step: new Float32Array([1 / w, 1 / h, 0, 0]) };
    gl.bindTexture(gl.TEXTURE_2D, t.tex);
    gl.texStorage2D(gl.TEXTURE_2D, 1, float ? gl.RGBA16F : gl.RGBA8, w, h);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
    gl.bindFramebuffer(gl.FRAMEBUFFER, t.fb);
    gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, t.tex, 0);
    return t;
  }

  function size(s: Surface): void {
    const k = Math.min(1, (soft ? SOFT_SIDE : MAX_SIDE) / Math.max(s.dw, s.dh));
    canvas.width = full.size[0] = Math.max(2, Math.round(s.dw * k));
    canvas.height = full.size[1] = Math.max(2, Math.round(s.dh * k));
    made = 0;
  }

  /** The march's target and the bloom's, each half the one before. */
  function allocate(): void {
    for (const t of targets) {
      gl.deleteFramebuffer(t.fb);
      gl.deleteTexture(t.tex);
    }
    const [w, h] = full.size;
    const k = Math.min(1, Math.sqrt(MAX_PIXELS / (w * h))) * m.scale * (def.share ?? 1);
    const float = gl.getExtension('EXT_color_buffer_float') !== null;
    gl.activeTexture(gl.TEXTURE0);
    targets = Array.from({ length: LEVELS + 1 }, (_, i) => target(Math.max(2, Math.round(w * k) >> i), Math.max(2, Math.round(h * k) >> i), float));
    targets[1].step[2] = 0;
    targets[0].step[2] = 1; // the first pass down weighs
    made = m.scale;
  }

  function pass(prog: Program, from: Target | null, to: Target): void {
    gl.bindFramebuffer(gl.FRAMEBUFFER, to.fb);
    gl.viewport(0, 0, to.size[0], to.size[1]);
    gl.useProgram(prog.p);
    gl.uniform2fv(prog.at.uRes, to.size);
    if (from) {
      gl.bindTexture(gl.TEXTURE_2D, from.tex);
      gl.uniform4fv(prog.at.uStep, from.step);
    }
    gl.drawArrays(gl.TRIANGLES, 0, 3);
  }

  function render(): void {
    if (made !== m.scale) allocate();
    const [form, down, up, final] = programs;
    gl.useProgram(form.p);
    gl.uniform4fv(form.at.U, u);
    gl.uniform3fv(form.at.uFloor, floor);
    gl.uniform3fv(form.at.uWarm, warm);
    gl.uniform3fv(form.at.uAccent, accent);
    pass(form, null, targets[0]);
    gl.activeTexture(gl.TEXTURE0);
    for (let i = 0; i < LEVELS; i++) pass(down, targets[i], targets[i + 1]);
    gl.enable(gl.BLEND);
    gl.blendFunc(gl.ONE, gl.ONE);
    for (let i = LEVELS; i > 1; i--) pass(up, targets[i], targets[i - 1]);
    gl.disable(gl.BLEND);
    gl.useProgram(final.p);
    gl.uniform3fv(final.at.uFloor, floor);
    gl.activeTexture(gl.TEXTURE1);
    gl.bindTexture(gl.TEXTURE_2D, targets[1].tex);
    gl.activeTexture(gl.TEXTURE0);
    const s = targets[0].step;
    s[2] = 1 + (frames % 997);
    s[3] = m.light * light.dim;
    pass(final, targets[0], full);
    s[2] = 1;
  }

  /** Follow the machine, half a second at a time. */
  function pace(dt: number): void {
    m.sum += dt;
    if (++frames % 30 > 0) return;
    const mean = m.sum / 30;
    m.sum = 0;
    if (m.free > 0) return;
    if (mean <= SLOW_MS) {
      slow = steps = 0;
      if (m.scale === 1 || ++good < wait) return;
      good = 0;
      wait *= 2;
      m.scale = Math.min(1, m.scale / 0.85);
      return;
    }
    good = 0;
    if (++slow < 2) return;
    slow = 0;
    if (steps === 0) {
      m.from = m.scale;
      m.before = mean;
    }
    if (steps < 4 && m.scale > MIN_SCALE) {
      steps++;
      m.scale = Math.max(MIN_SCALE, m.scale * 0.85);
    } else if (steps > 0 && steps < 5 && mean > m.before * 0.9) {
      steps = 5; // half the pixels bought nothing: the frames are lost elsewhere
      m.scale = m.from;
    } else if (steps === 4 || mean > m.before * 1.25) steps = 0; // that helped, but not enough; or it got worse since
  }

  function tint(dt: number): void {
    let from = INPUT;
    for (let i = 0; i < feed.kind.length; i++) {
      const kind = feed.kind[i];
      from = kind === 'rec' ? REC : kind === 'dub' && from !== REC ? DUB : kind === 'play' && from === INPUT ? PLAY : from;
    }
    const k = 1 - Math.exp(-dt / 200);
    for (let i = 0; i < 3; i++) accent[i] += (rgb[from + i] - accent[i]) * k;
  }

  const onLost = (e: Event): void => e.preventDefault();
  canvas.addEventListener('webglcontextlost', onLost);
  canvas.addEventListener('webglcontextrestored', build);
  resetSound();
  m.last = m.free = m.sum = 0;
  m.scale = 1;
  build();

  return {
    layout(s: Surface) {
      const linear = (hex: string, to: Float32Array, at: number): void => {
        rgbInto(hex, to, at);
        for (let i = at; i < at + 3; i++) to[i] = to[i] <= 0.04045 ? to[i] / 12.92 : ((to[i] + 0.055) / 1.055) ** 2.4;
      };
      linear(s.pal.bg, floor, 0);
      linear(s.pal.engaged, warm, 0);
      linear(s.pal.play, rgb, PLAY);
      linear(s.pal.dub, rgb, DUB);
      linear(s.pal.rec, rgb, REC);
      linear(s.pal.cyan, rgb, INPUT);
      size(s);
      m.free = 0;
      plain = null;
      s.ctx.fillStyle = s.pal.bg;
      s.ctx.fillRect(0, 0, s.dw, s.dh);
      s.countX = s.w / 2;
      s.countY = s.h / 2;
      s.countSize = clamp(0.36 * s.h, 140, 480);
    },
    draw(s: Surface, now: number) {
      const dt = m.last === 0 ? 16 : Math.min(100, now - m.last);
      m.last = now;
      hearSound(dt);
      tint(dt);
      step(sound, u, rgb);
      if (broken || gl.isContextLost()) {
        if (!plain) {
          plain = orbit.create();
          plain.layout(s);
        }
        return plain.draw(s, now);
      }
      if (!linked) {
        link();
        return plain?.draw(s, now);
      }
      pace(dt);
      if (now < m.free) return;
      m.light = Math.min(1, m.light + dt / 350);
      const from = performance.now();
      render();
      if (gl.isContextLost()) return;
      plain = null;
      s.ctx.globalAlpha = 1;
      s.ctx.drawImage(canvas, 0, 0, s.dw, s.dh);
      const took = performance.now() - from;
      m.free = took > HELD_MS ? now + (soft ? 10 * took : Math.min(10 * took, 500)) : 0;
      held = took > HELD_MS ? held + 1 : 0;
      // One long draw may be a GPU building its pipeline; two that long are software GL.
      if (held < (!soft && took > STUCK_MS ? 2 : 3)) return;
      held = 0;
      if (soft) m.scale = Math.max(0.5, m.scale * 0.6);
      else m.free = 0;
      soft = true;
      m.light = 1; // no fade in at a frame a second
      size(s);
    },
    hit: (x, y) => plain?.hit(x, y) ?? -1,
    dispose() {
      canvas.removeEventListener('webglcontextlost', onLost);
      canvas.removeEventListener('webglcontextrestored', build);
      gl.getExtension('WEBGL_lose_context')?.loseContext(); // and all that was made in it
      canvas.width = canvas.height = 0;
    },
  };
}

export const picture = (def: Picture): StageViewDef => ({ id: def.id, name: def.name, wantsScope: true, create: () => createPicture(def) });
