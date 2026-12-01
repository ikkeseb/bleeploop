/* Shared DSP glass visualizers & hardware knob/footswitch builders for BleepLoop effect face mockups.
   Every visual maps strictly to real lf-engine parameters (ECHO: time/feedback/level, REVERB: level,
   RING MOD: freq/level, OTT: depth/time/up/down). Zero fake controls. */

(function (global) {
  const rgba = (c, a) => `rgba(${c[0]},${c[1]},${c[2]},${a})`;

  /* ---------- Hardware Knob HTML Builder ---------- */
  // Supports two machined hardware styles:
  // - 'maskin': the accepted ott.html knurled charcoal knob with LED dot ring (hero) or printed ticks
  // - 'stomp': Neural-DSP-grade machined anodized aluminum stompbox knob with deep overhead shadow,
  //            beveled metallic skirt, scalloped flute grip, bright engraved indicator, and LED arc/ring
  function buildKnob(opts) {
    const {
      s = 92,
      v = 0.5,
      hero = false,
      style = 'maskin',
      ringDots = 31,
      ticks = 11,
      accent = null,      // optional CSS color for LED ring dots
      accentGlow = null,
      ring = null,        // override: true/false
      tickLabels = null,  // optional array of strings e.g. ['0', '50', '100']
    } = opts;

    const a = -135 + 270 * v;
    const useRing = ring !== null ? ring : hero;
    let deco = '';

    if (useRing) {
      const n = ringDots;
      const r = s / 2 + (style === 'stomp' ? Math.max(10, s * 0.115) : Math.max(10, s * 0.085));
      const pad = Math.ceil(r - s / 2 + 10);
      const W = s + pad * 2;
      const dotSize = s >= 130 ? 5 : s >= 86 ? 4 : 3.5;
      let d = '';
      for (let i = 0; i < n; i++) {
        const t = (-135 + 270 * i / (n - 1)) * Math.PI / 180;
        const on = i / (n - 1) <= v + 1e-6;
        const x = (W / 2 + r * Math.sin(t)).toFixed(2);
        const y = (W / 2 - r * Math.cos(t)).toFixed(2);
        const sty = on && accent
          ? `left:${x}px;top:${y}px;width:${dotSize}px;height:${dotSize}px;margin:${(-dotSize/2).toFixed(2)}px 0 0 ${(-dotSize/2).toFixed(2)}px;background:${accent};box-shadow:0 0 5px 1px ${accentGlow || accent}, 0 0 1.5px #fff;`
          : `left:${x}px;top:${y}px;width:${dotSize}px;height:${dotSize}px;margin:${(-dotSize/2).toFixed(2)}px 0 0 ${(-dotSize/2).toFixed(2)}px;`;
        d += `<i class="${on ? 'on' : ''}" style="${sty}"></i>`;
      }
      deco = `<div class="ring" style="width:${W}px;height:${W}px">${d}</div>`;
    } else {
      const n = ticks;
      const tl = s >= 100 ? 7 : 5.5;
      const gap = s >= 100 ? 5 : 4;
      const pad = gap + tl + 5;
      const W = s + pad * 2;
      const cc = W / 2;
      const r0 = s / 2 + gap;
      const r1 = r0 + tl;
      let t = '';
      // optional subtle arc track for stomp style
      if (style === 'stomp') {
        const ra = s / 2 + gap + 2;
        const a0 = -135 * Math.PI / 180, a1 = 135 * Math.PI / 180;
        const x0 = (cc + ra * Math.sin(a0)).toFixed(2), y0 = (cc - ra * Math.cos(a0)).toFixed(2);
        const x1 = (cc + ra * Math.sin(a1)).toFixed(2), y1 = (cc - ra * Math.cos(a1)).toFixed(2);
        t += `<path d="M${x0} ${y0} A${ra} ${ra} 0 1 1 ${x1} ${y1}" fill="none" stroke="rgba(255,255,255,.07)" stroke-width="1.2"/>`;
        const av = a * Math.PI / 180;
        const xv = (cc + ra * Math.sin(av)).toFixed(2), yv = (cc - ra * Math.cos(av)).toFixed(2);
        const large = (270 * v) > 180 ? 1 : 0;
        if (v > 0.01) {
          t += `<path d="M${x0} ${y0} A${ra} ${ra} 0 ${large} 1 ${xv} ${yv}" fill="none" stroke="${accent || '#fff3e0'}" stroke-width="1.6" stroke-linecap="round" opacity=".82"/>`;
        }
      }
      for (let i = 0; i < n; i++) {
        const q = (-135 + 270 * i / (n - 1)) * Math.PI / 180;
        const major = i === 0 || i === n - 1 || i === Math.floor(n / 2);
        const r2 = r1 + (major ? 2 : 0);
        const lit = style === 'stomp' && (i / (n - 1) <= v + 1e-6);
        const col = lit ? (accent || '#e4e8ee') : (major ? '#8f96a0' : '#555c65');
        t += `<line x1="${(cc + r0 * Math.sin(q)).toFixed(2)}" y1="${(cc - r0 * Math.cos(q)).toFixed(2)}" x2="${(cc + r2 * Math.sin(q)).toFixed(2)}" y2="${(cc - r2 * Math.cos(q)).toFixed(2)}" stroke="${col}" stroke-width="${major ? 1.5 : 1.25}" stroke-linecap="round" opacity="${lit ? .9 : 1}"/>`;
      }
      deco = `<svg class="ticks" width="${W}" height="${W}">${t}</svg>`;
    }

    const kd = (360 * 1.35 / (Math.PI * s)).toFixed(3) + 'deg';
    const pw = s >= 140 ? '3px' : s >= 90 ? '2.5px' : '2px';

    if (style === 'stomp') {
      // Sculpted machined aluminum stompbox knob with soft cast shadow, chamfered metallic base skirt,
      // fine knurled rim, and recessed brushed-gunmetal top dish + bright milled pointer
      return `<div class="k ks" style="--s:${s}px;--a:${a}deg;--kd:${kd};--pw:${pw};width:${s}px;height:${s}px;">
        ${deco}
        <div class="k-cast"></div>
        <div class="k-skirt"></div>
        <div class="k-knurl"></div>
        <div class="k-chamfer"></div>
        <div class="k-top"></div>
        <div class="k-ptr"></div>
      </div>`;
    }

    return `<div class="k kb ${hero ? 'is-hero' : ''}" style="--s:${s}px;--a:${a}deg;--kd:${kd};--pw:${pw};width:${s}px;height:${s}px;">
      ${deco}
      <div class="body"></div>
      <div class="cap"></div>
      <div class="ptr"></div>
    </div>`;
  }

  /* ---------- Hardware Machined Stomp Footswitch Builder ---------- */
  function buildFootswitch(opts = {}) {
    const { size = 56, on = true, ledColor = '#45d295', ledGlow = 'rgba(69,210,149,.58)', compact = false } = opts;
    const ledSize = compact ? 10 : 12;
    return `
      <div class="stomp-unit ${on ? 'is-on' : 'is-off'}">
        <div class="jewel" style="--j:${ledSize}px;--jc:${ledColor};--jg:${ledGlow};">
          <i class="j-bezel"></i>
          <i class="j-lens"></i>
        </div>
        <div class="footsw" style="--fs:${size}px;">
          <div class="fs-cast"></div>
          <div class="fs-washer"></div>
          <div class="fs-nut"></div>
          <div class="fs-collar"></div>
          <div class="fs-plunger"></div>
        </div>
      </div>`;
  }

  /* ---------- 1. ECHO (Stereo Tempo Delay) Glass Visualizer ---------- */
  // Uses the real lf-engine echo formula: repeats at k * divBeats, amplitude = level * sqrt(1 - fb^2) * fb^(k-1)
  function drawEchoGlass(cv, opts = {}) {
    const {
      bpm = 120,
      divBeats = 0.75,   // 1/8. dotted eighth = 0.75 beats (375ms @ 120 BPM)
      feedback = 0.52,
      level = 0.55,
      compact = false,
      palette = 'warm',  // 'warm' (MASKIN warm-white + amber) or 'ice' (Stompbox cool-ice + warm-white)
    } = opts;

    const dpr = window.devicePixelRatio || 1;
    const W = cv.clientWidth, H = cv.clientHeight;
    cv.width = Math.round(W * dpr);
    cv.height = Math.round(H * dpr);
    const g = cv.getContext('2d');
    g.setTransform(dpr, 0, 0, dpr, 0, 0);
    g.clearRect(0, 0, W, H);

    const DRY = [228, 233, 240];
    const TAP_HI = palette === 'ice' ? [226, 244, 255] : [255, 243, 224];
    const TAP_BODY = palette === 'ice' ? [125, 211, 252] : [255, 176, 46];
    const CURVE = palette === 'ice' ? [147, 220, 255] : [255, 212, 148];
    const NEUT = [214, 219, 225];
    const UNLIT = '#121417';

    const padL = compact ? 14 : 26;
    const padR = compact ? 22 : 34;
    const padT = compact ? 28 : 38;
    const padB = compact ? 22 : 28;
    const meterW = compact ? 5 : 6;
    const x0 = padL;
    const x1 = W - padR - meterW - (compact ? 8 : 14);
    const plotW = x1 - x0;
    const yTop = padT;
    const yBot = H - padB;
    const yMid = Math.round(yTop + (yBot - yTop) * 0.62); // Stereo L (above, dominant) / R (below, reflection)
    const maxUp = yMid - yTop - 6;
    const maxDn = yBot - yMid - 4;

    const totalBeats = 4.0; // 1 full 4/4 bar shown on timeline
    const xAtBeat = b => x0 + (b / totalBeats) * plotW;

    // Subtle horizontal grid lines
    g.fillStyle = 'rgba(255,255,255,.045)';
    g.fillRect(x0, yTop, plotW, 1);
    g.fillRect(x0, Math.round(yMid - maxUp * 0.5), plotW, 1);
    g.fillRect(x0, yBot, plotW, 1);

    // Engraved zero axis
    g.fillStyle = '#000';
    g.fillRect(x0, yMid + 1, plotW, 1);
    g.fillStyle = 'rgba(255,255,255,.18)';
    g.fillRect(x0, yMid, plotW, 1);

    // Beat gridlines (4 beats + 16th ticks along floor)
    for (let s = 0; s <= 16; s++) {
      const b = s * 0.25;
      const x = Math.round(xAtBeat(b));
      const isBeat = s % 4 === 0;
      const isHalf = s % 2 === 0;
      if (isBeat) {
        g.fillStyle = s === 0 ? 'rgba(255,255,255,.16)' : 'rgba(255,255,255,.085)';
        g.fillRect(x, yTop, 1, yBot - yTop);
      } else if (isHalf) {
        g.fillStyle = 'rgba(255,255,255,.03)';
        g.fillRect(x, yTop + 8, 1, yBot - yTop - 8);
      }
      g.fillStyle = isBeat ? 'rgba(255,255,255,.26)' : 'rgba(255,255,255,.11)';
      g.fillRect(x, yBot + 1, 1, isBeat ? 5 : 3);
    }

    // Compute exact echo tap series (matching lf-engine compensation sqrt(1 - fb^2))
    const comp = Math.sqrt(Math.max(0.05, 1 - feedback * feedback));
    const taps = [];
    // Dry transient at beat 0.08
    const bStart = 0.08;
    taps.push({ beat: bStart, amp: 0.94, dry: true, k: 0 });
    for (let k = 1; k <= 12; k++) {
      const b = bStart + k * divBeats;
      if (b > totalBeats - 0.04) break;
      const amp = Math.min(0.95, level * comp * 1.45 * Math.pow(feedback, k - 1));
      if (amp < 0.025) break;
      taps.push({ beat: b, amp, dry: false, k });
    }

    // Draw smooth exponential decay ceiling curve across wet taps
    const wetTaps = taps.filter(t => !t.dry);
    if (wetTaps.length >= 2) {
      g.save();
      g.beginPath();
      const tFirst = wetTaps[0].beat;
      const tLast = Math.min(totalBeats - 0.05, wetTaps[wetTaps.length - 1].beat + divBeats * 0.45);
      const steps = 60;
      for (let i = 0; i <= steps; i++) {
        const b = tFirst + (tLast - tFirst) * (i / steps);
        const kCont = (b - bStart) / divBeats;
        const env = Math.min(0.95, level * comp * 1.45 * Math.pow(feedback, kCont - 1));
        const px = xAtBeat(b);
        const py = yMid - env * maxUp;
        if (i === 0) g.moveTo(px, py); else g.lineTo(px, py);
      }
      g.strokeStyle = rgba(CURVE, 0.28);
      g.lineWidth = 1.2;
      g.setLineDash([3, 4]);
      g.stroke();
      g.restore();
    }

    // Draw each tap as a sculpted plucked-guitar transient cluster of fine vertical stripes
    // (echoing BleepLoop's accepted stripe waveform language!)
    const stripePitch = compact ? 3 : 3;
    const stripeW = compact ? 1.8 : 2;
    const burstBeats = Math.min(divBeats * 0.62, 0.42);

    taps.forEach(tap => {
      const tx0 = xAtBeat(tap.beat);
      const burstPx = Math.max(compact ? 14 : 22, (burstBeats / totalBeats) * plotW);
      const colHi = tap.dry ? DRY : TAP_HI;
      const colBody = tap.dry ? DRY : TAP_BODY;
      const fadeK = tap.dry ? 1 : Math.pow(0.88, tap.k - 1);

      // Subtle glow under leading tap edge
      const hUp0 = tap.amp * maxUp;
      const hDn0 = tap.amp * maxDn * (tap.dry ? 0.72 : (0.68 + 0.08 * Math.sin(tap.k * 1.7)));

      // Vertical stripes decaying inside each guitar pluck burst
      const count = Math.floor(burstPx / stripePitch);
      for (let i = 0; i < count; i++) {
        const u = i / Math.max(1, count - 1);
        const env = (i === 0 ? 1.0 : Math.exp(-u * 3.1) * (0.85 + 0.15 * Math.sin(i * 1.9 + tap.k)));
        const sx = Math.round(tx0 + i * stripePitch);
        if (sx >= x1 - 1) break;
        const hu = Math.max(1.5, hUp0 * env);
        const hd = Math.max(1, hDn0 * env * (0.92 + 0.08 * Math.cos(i * 1.3 + tap.k)));

        const isLead = i === 0;
        const alphaTop = (isLead ? 0.96 : (0.18 + 0.66 * (1 - u))) * (tap.dry ? 0.95 : (0.45 + 0.55 * fadeK));

        // Upper (L) stripe
        const grU = g.createLinearGradient(0, yMid, 0, yMid - hu);
        grU.addColorStop(0, rgba(colBody, alphaTop * 0.14));
        grU.addColorStop(0.55, rgba(colBody, alphaTop * 0.62));
        grU.addColorStop(1, rgba(isLead ? colHi : colBody, alphaTop));
        g.fillStyle = grU;
        if (isLead) {
          g.shadowColor = rgba(colHi, tap.dry ? 0.38 : 0.55 * fadeK);
          g.shadowBlur = tap.dry ? 5 : 6;
        }
        g.fillRect(sx, yMid - hu, stripeW, hu);
        g.shadowBlur = 0;

        // Lower (R stereo mirror) stripe
        const grD = g.createLinearGradient(0, yMid + 1, 0, yMid + 1 + hd);
        grD.addColorStop(0, rgba(colBody, alphaTop * 0.10));
        grD.addColorStop(1, rgba(colBody, alphaTop * 0.42));
        g.fillStyle = grD;
        g.fillRect(sx, yMid + 1, stripeW, hd);
      }

      // Crisp peak cap marker on each repeat tap
      g.fillStyle = rgba(colHi, tap.dry ? 0.95 : (0.55 + 0.45 * fadeK));
      g.fillRect(Math.round(tx0) - 0.5, Math.round(yMid - hUp0) - 1.5, stripeW + 1, 2);

      // Tiny tap index dot on axis
      if (!tap.dry) {
        g.fillStyle = rgba(colHi, 0.55 * fadeK + 0.15);
        g.beginPath();
        g.arc(tx0 + 1, yBot + 3, compact ? 1.5 : 2, 0, Math.PI * 2);
        g.fill();
      }
    });

    // Right-hand live wet level meter (matching OTT's neutral segmented meter)
    const mx = W - padR - meterW + 4;
    const nc = Math.floor((yBot - yTop) / 4);
    const litCells = Math.round(nc * (0.28 + level * 0.46));
    const pkCell = Math.min(nc - 1, litCells + 3);
    for (let k = 0; k < nc; k++) {
      const y = yBot - (k + 1) * 4 + 1;
      g.fillStyle = UNLIT;
      g.fillRect(mx, y, meterW, 3);
      if (k < litCells) {
        const frac = k / nc;
        const c = frac > 0.78 ? TAP_BODY : NEUT;
        g.fillStyle = rgba(c, 0.35 + 0.48 * frac);
        g.fillRect(mx, y, meterW, 3);
      } else if (k === pkCell) {
        g.fillStyle = rgba(TAP_HI, 0.75);
        g.fillRect(mx, y, meterW, 3);
      }
    }

    // Dynamic beat labels aligned exactly under beat gridlines if labelBox is supplied
    if (opts.labelBox) {
      const fz = compact ? 10 : 12;
      const bot = compact ? 5 : 7;
      let html = `<span class="t lg" style="left:${Math.round(xAtBeat(bStart))}px;bottom:${bot}px;font-size:${compact ? 9 : 11}px;color:#aeb5be;letter-spacing:.08em;transform:translateX(-20%)">DRY</span>`;
      [1, 2, 3].forEach(b => {
        html += `<span class="t num" style="left:${Math.round(xAtBeat(b))}px;bottom:${bot}px;font-size:${fz}px;color:#717882;transform:translateX(-50%)">${b + 1}</span>`;
      });
      opts.labelBox.insertAdjacentHTML('beforeend', html);
    }
  }

  /* ---------- 2. REVERB (Stereo Convolution Hall) Glass Visualizer ---------- */
  function drawReverbGlass(cv, opts = {}) {
    const {
      level = 0.64,
      compact = false,
      palette = 'cool', // 'cool' (ice-silver-teal) or 'warm' (warm-white + silver)
    } = opts;

    const dpr = window.devicePixelRatio || 1;
    const W = cv.clientWidth, H = cv.clientHeight;
    cv.width = Math.round(W * dpr);
    cv.height = Math.round(H * dpr);
    const g = cv.getContext('2d');
    g.setTransform(dpr, 0, 0, dpr, 0, 0);
    g.clearRect(0, 0, W, H);

    const TAIL_HI = palette === 'cool' ? [214, 242, 250] : [255, 243, 224];
    const TAIL_BODY = palette === 'cool' ? [116, 204, 224] : [188, 206, 222];
    const TAIL_DEEP = palette === 'cool' ? [56, 152, 186] : [132, 148, 166];
    const NEUT = [214, 219, 225];
    const UNLIT = '#121417';

    const padL = compact ? 12 : 20;
    const padR = compact ? 22 : 28;
    const padT = compact ? 28 : 34;
    const padB = compact ? 20 : 24;
    const meterW = compact ? 4 : 5;
    const x0 = padL;
    const x1 = W - padR - meterW * 2 - 12;
    const plotW = x1 - x0;
    const yTop = padT;
    const yBot = H - padB;
    const yMid = Math.round((yTop + yBot) / 2);
    const halfH = (yBot - yTop) / 2 - 4;

    // Subtle grid & engraved center stereo axis
    g.fillStyle = 'rgba(255,255,255,.04)';
    g.fillRect(x0, yTop, plotW, 1);
    g.fillRect(x0, yBot, plotW, 1);
    g.fillStyle = '#000';
    g.fillRect(x0, yMid + 1, plotW, 1);
    g.fillStyle = 'rgba(255,255,255,.16)';
    g.fillRect(x0, yMid, plotW, 1);

    // Time divisions (0s, 0.6s, 1.2s, 1.8s, 2.4s)
    for (let i = 0; i <= 4; i++) {
      const x = Math.round(x0 + (plotW * i) / 4);
      g.fillStyle = 'rgba(255,255,255,.055)';
      g.fillRect(x, yTop, 1, yBot - yTop);
      g.fillStyle = 'rgba(255,255,255,.18)';
      g.fillRect(x, yBot + 1, 1, 4);
    }

    // Soft diffused stereo cloud glow behind stripes
    const scale = 0.25 + 0.75 * level;
    const rad = g.createRadialGradient(x0 + plotW * 0.16, yMid, 4, x0 + plotW * 0.28, yMid, plotW * 0.65);
    rad.addColorStop(0, rgba(TAIL_BODY, 0.22 * scale));
    rad.addColorStop(0.5, rgba(TAIL_DEEP, 0.08 * scale));
    rad.addColorStop(1, rgba(TAIL_DEEP, 0));
    g.fillStyle = rad;
    g.fillRect(x0, yTop, plotW, yBot - yTop);

    // Deterministic stereo impulse response envelope (L upper, R lower, slightly decorrelated)
    const hash = n => { const x = Math.sin(n * 91.7 + 17.3) * 43758.5453; return x - Math.floor(x); };
    const envL = [], envR = [];
    const pitch = 3;
    for (let dx = 0; dx + 2 <= plotW; dx += pitch) {
      const u = dx / plotW;
      // Fast pre-delay swell + lush exponential decay
      const attack = u < 0.06 ? Math.pow(u / 0.06, 0.55) : 1;
      const decay = Math.exp(-u * 2.55);
      // Early reflection sparkle in first 18%
      const erL = u < 0.18 ? 0.22 * Math.pow(Math.sin(u * 95), 2) : 0;
      const erR = u < 0.18 ? 0.22 * Math.pow(Math.cos(u * 87 + 0.8), 2) : 0;
      const shimmerL = 0.78 + 0.22 * (0.5 + 0.5 * Math.sin(u * 42) * hash(dx + 1));
      const shimmerR = 0.78 + 0.22 * (0.5 + 0.5 * Math.cos(u * 39 + 1.4) * hash(dx + 97));
      const vL = Math.min(0.96, attack * (decay * shimmerL + erL) * scale);
      const vR = Math.min(0.96, attack * (decay * shimmerR + erR) * scale);
      envL.push([x0 + dx, yMid - vL * halfH, vL, u]);
      envR.push([x0 + dx, yMid + 1 + vR * halfH, vR, u]);

      const a = (0.2 + 0.78 * Math.exp(-u * 1.4)) * scale;
      // Upper L stripe
      const grL = g.createLinearGradient(0, yMid, 0, yMid - vL * halfH);
      grL.addColorStop(0, rgba(TAIL_DEEP, a * 0.15));
      grL.addColorStop(0.6, rgba(TAIL_BODY, a * 0.55));
      grL.addColorStop(1, rgba(TAIL_HI, a * 0.92));
      g.fillStyle = grL;
      g.fillRect(x0 + dx, yMid - vL * halfH, 2, vL * halfH);

      // Lower R stripe
      const grR = g.createLinearGradient(0, yMid + 1, 0, yMid + 1 + vR * halfH);
      grR.addColorStop(0, rgba(TAIL_DEEP, a * 0.15));
      grR.addColorStop(0.6, rgba(TAIL_BODY, a * 0.50));
      grR.addColorStop(1, rgba(TAIL_HI, a * 0.82));
      g.fillStyle = grR;
      g.fillRect(x0 + dx, yMid + 1, 2, vR * halfH);
    }

    // Crisp luminous outer ridge line for L and R
    [envL, envR].forEach((pts, idx) => {
      g.save();
      g.beginPath();
      pts.forEach(([x, y], i) => { if (i === 0) g.moveTo(x + 1, y); else g.lineTo(x + 1, y); });
      g.strokeStyle = rgba(TAIL_HI, idx === 0 ? 0.75 * scale : 0.58 * scale);
      g.lineWidth = 1.25;
      g.shadowColor = rgba(TAIL_BODY, 0.5 * scale);
      g.shadowBlur = 4;
      g.stroke();
      g.restore();
    });

    // Dual stereo L/R tail meters on right edge
    const nc = Math.floor((yBot - yTop) / 4);
    [0.64 * scale, 0.59 * scale].forEach((lv, ch) => {
      const mx = W - padR - meterW * (2 - ch) - (ch === 0 ? 3 : 0) + 4;
      const lit = Math.round(nc * lv);
      for (let k = 0; k < nc; k++) {
        const y = yBot - (k + 1) * 4 + 1;
        g.fillStyle = UNLIT;
        g.fillRect(mx, y, meterW, 3);
        if (k < lit) {
          g.fillStyle = rgba(k > nc * 0.65 ? TAIL_HI : TAIL_BODY, 0.35 + 0.5 * (k / nc));
          g.fillRect(mx, y, meterW, 3);
        }
      }
    });

    if (opts.labelBox) {
      const fz = compact ? 10 : 11;
      const bot = compact ? 5 : 6;
      const html =
        `<span class="t num" style="left:${x0}px;bottom:${bot}px;font-size:${fz}px;color:#6c737d">0s</span>` +
        `<span class="t num" style="left:${Math.round(x0 + plotW * 0.5)}px;bottom:${bot}px;font-size:${fz}px;color:#6c737d;transform:translateX(-50%)">1.2s</span>` +
        `<span class="t num" style="left:${Math.round(x1)}px;bottom:${bot}px;font-size:${fz}px;color:#6c737d;transform:translateX(-100%)">2.4s</span>`;
      opts.labelBox.insertAdjacentHTML('beforeend', html);
    }
  }

  /* ---------- 3. RING MOD (Sine Carrier Modulator) Glass Visualizer ---------- */
  function drawRingGlass(cv, opts = {}) {
    const {
      freq = 440,
      level = 0.45,
      compact = false,
    } = opts;

    const dpr = window.devicePixelRatio || 1;
    const W = cv.clientWidth, H = cv.clientHeight;
    cv.width = Math.round(W * dpr);
    cv.height = Math.round(H * dpr);
    const g = cv.getContext('2d');
    g.setTransform(dpr, 0, 0, dpr, 0, 0);
    g.clearRect(0, 0, W, H);

    const CAR_HI = [255, 243, 224];
    const CAR_AMB = [255, 176, 46];
    const CAR_DEEP = [217, 119, 24];

    const padL = compact ? 12 : 18;
    const padR = compact ? 12 : 18;
    const padT = compact ? 28 : 34;
    const scaleH = compact ? 20 : 24;
    const padB = scaleH + 10;
    const x0 = padL;
    const x1 = W - padR;
    const plotW = x1 - x0;
    const yTop = padT;
    const yBot = H - padB;
    const yMid = Math.round((yTop + yBot) / 2);
    const ampMax = (yBot - yTop) / 2 - 4;

    // Subtle horizontal grid & center axis
    g.fillStyle = 'rgba(255,255,255,.045)';
    g.fillRect(x0, yTop, plotW, 1);
    g.fillRect(x0, yBot, plotW, 1);
    g.fillStyle = '#000';
    g.fillRect(x0, yMid + 1, plotW, 1);
    g.fillStyle = 'rgba(255,255,255,.15)';
    g.fillRect(x0, yMid, plotW, 1);

    // Modulated carrier wave: product of guitar tone (2 cycles) and carrier (density scaled by log freq)
    const carrierCycles = 6 + 18 * (Math.log(freq / 20) / Math.log(1500 / 20));
    const wetScale = 0.28 + 0.72 * level;

    // Vertical fill columns inside the modulated envelope
    for (let dx = 0; dx < plotW; dx += 3) {
      const u = dx / plotW;
      const win = Math.sin(Math.PI * u); // clean fade at edges
      const sig = Math.sin(u * Math.PI * 3.0) * (0.65 + 0.35 * Math.sin(u * Math.PI * 1.5 + 0.4));
      const car = Math.sin(u * Math.PI * 2 * carrierCycles);
      const env = Math.abs(sig) * Math.pow(win, 0.55) * wetScale;
      const yVal = sig * car * Math.pow(win, 0.55) * wetScale;

      const he = env * ampMax;
      if (he > 1) {
        const gr = g.createLinearGradient(0, yMid - he, 0, yMid + he);
        gr.addColorStop(0, rgba(CAR_AMB, 0.26 * Math.abs(car) + 0.08));
        gr.addColorStop(0.5, rgba(CAR_DEEP, 0.05));
        gr.addColorStop(1, rgba(CAR_AMB, 0.26 * Math.abs(car) + 0.08));
        g.fillStyle = gr;
        g.fillRect(x0 + dx, yMid - he, 2, he * 2);
      }
      // Subtle bright carrier sample tick
      const py = yMid - yVal * ampMax;
      g.fillStyle = rgba(CAR_HI, 0.22);
      g.fillRect(x0 + dx, py, 1.5, 1.5);
    }

    // Crisp glowing modulated sine waveform trace
    g.save();
    g.beginPath();
    const N = Math.round(plotW * 1.5);
    for (let i = 0; i <= N; i++) {
      const u = i / N;
      const win = Math.pow(Math.sin(Math.PI * u), 0.55);
      const sig = Math.sin(u * Math.PI * 3.0) * (0.65 + 0.35 * Math.sin(u * Math.PI * 1.5 + 0.4));
      const car = Math.sin(u * Math.PI * 2 * carrierCycles);
      const px = x0 + u * plotW;
      const py = yMid - sig * car * win * wetScale * ampMax;
      if (i === 0) g.moveTo(px, py); else g.lineTo(px, py);
    }
    g.strokeStyle = rgba(CAR_AMB, 0.92);
    g.lineWidth = 1.4;
    g.shadowColor = rgba(CAR_AMB, 0.55);
    g.shadowBlur = 5;
    g.stroke();
    g.restore();

    // Subtle upper/lower dry modulation envelope
    for (const sign of [-1, 1]) {
      g.beginPath();
      for (let i = 0; i <= 100; i++) {
        const u = i / 100;
        const win = Math.pow(Math.sin(Math.PI * u), 0.55);
        const sig = Math.abs(Math.sin(u * Math.PI * 3.0) * (0.65 + 0.35 * Math.sin(u * Math.PI * 1.5 + 0.4)));
        const px = x0 + u * plotW;
        const py = yMid + sign * sig * win * wetScale * ampMax;
        if (i === 0) g.moveTo(px, py); else g.lineTo(px, py);
      }
      g.strokeStyle = rgba(CAR_HI, 0.28);
      g.lineWidth = 1;
      g.stroke();
    }

    // Logarithmic frequency scale bar (20 Hz .. 1500 Hz) with glowing cursor at `freq`
    const sy = H - 14;
    g.fillStyle = '#191d22';
    g.fillRect(x0, sy, plotW, 3);
    const logPos = f => Math.log(f / 20) / Math.log(1500 / 20);
    const fx = x0 + logPos(freq) * plotW;

    // Lit bar from 20 Hz to freq
    const grF = g.createLinearGradient(x0, 0, fx, 0);
    grF.addColorStop(0, rgba(CAR_DEEP, 0.4));
    grF.addColorStop(1, rgba(CAR_AMB, 0.9));
    g.fillStyle = grF;
    g.fillRect(x0, sy, fx - x0, 3);

    // Reference ticks (20, 100, 440, 1500)
    [20, 100, 440, 1500].forEach(f => {
      const tx = Math.round(x0 + logPos(f) * plotW);
      g.fillStyle = 'rgba(255,255,255,.2)';
      g.fillRect(tx, sy - 3, 1, 9);
    });

    // Cursor jewel
    g.save();
    g.fillStyle = '#fff3e0';
    g.shadowColor = rgba(CAR_AMB, 0.85);
    g.shadowBlur = 6;
    g.fillRect(Math.round(fx) - 1.5, sy - 3, 3, 9);
    g.restore();

    if (opts.labelBox) {
      const fz = compact ? 9 : 10;
      const topY = sy - (compact ? 15 : 16);
      const html =
        `<span class="t num" style="left:${x0}px;top:${topY}px;font-size:${fz}px;color:#666d77">20 Hz</span>` +
        `<span class="t num" style="left:${Math.round(x1)}px;top:${topY}px;font-size:${fz}px;color:#666d77;transform:translateX(-100%)">1.5 kHz</span>`;
      opts.labelBox.insertAdjacentHTML('beforeend', html);
    }
  }

  /* ---------- 4. OTT (3-Band Multiband Compressor) Glass Visualizer ---------- */
  // Faithful port of accepted docs/redesign/ott.js, responsive to any canvas width/height!
  function drawOttGlass(cv, opts = {}) {
    const {
      depth = 0.5,
      time = 0.5,
      up = 1.0,
      down = 1.0,
      compact = false,
      labelBox = null,
    } = opts;

    const dpr = window.devicePixelRatio || 1;
    const W = cv.clientWidth, H = cv.clientHeight;
    cv.width = Math.round(W * dpr);
    cv.height = Math.round(H * dpr);
    const g = cv.getContext('2d');
    g.setTransform(dpr, 0, 0, dpr, 0, 0);
    g.clearRect(0, 0, W, H);

    const hash = n => { const x = Math.sin(n * 127.1 + 311.7) * 43758.5453; return x - Math.floor(x); };
    const BANDS = [
      { name: 'LOW', step: 2, pat: [1, 0], ex: [1.62], A: -17, acc: 0, fall: 20, ft: .3, slope: 3.2, floor: -41, seed: 1, tu: -30, td: -12, att: .06, rel: .32 },
      { name: 'MID', step: .25, pat: [1, 1, 0, 1, 1, 0, 1, 1], A: -13, acc: 1.5, fall: 4, ft: .06, slope: 6, floor: -40, seed: 2, tu: -32, td: -24, att: .045, rel: .17 },
      { name: 'HIGH', step: .25, pat: [1, 0, 0, 1, 0, 0, 1, 0], A: -20, acc: 1, fall: 22, ft: .085, slope: 5, floor: -42, seed: 3, tu: -32, td: -14, att: .03, rel: .07 }
    ];
    function level(b, t) {
      let L = b.floor + .8 * Math.sin(t * 1.3 + b.seed) + .5 * Math.sin(t * 3.1 + b.seed * 2);
      const n1 = Math.floor(t / b.step), on = [];
      for (let n = Math.max(0, n1 - 40); n <= n1; n++) if (b.pat[n % b.pat.length]) on.push([n * b.step + (hash(n + b.seed * 97) - .5) * .014, n]);
      if (b.ex) for (let k = Math.max(0, Math.floor(t / (b.step * b.pat.length)) - 3); k * b.step * b.pat.length <= t; k++)
        for (const o of b.ex) on.push([k * b.step * b.pat.length + o, 1000 + k, -11]);
      for (const [th, n, off = 0] of on) {
        if (t < th) continue;
        const d = t - th, A = b.A + off + (n % 8 === 0 ? b.acc : 0) + (hash(n * 3 + b.seed) - .5) * 3;
        const onset = d < .012 ? .5 - .5 * Math.cos(Math.PI * d / .012) : 1;
        L = Math.max(L, A - b.fall * (1 - Math.exp(-d / b.ft)) - b.slope * d - (1 - onset) * 40);
      }
      return L;
    }
    const FS = 300, HIST = 3, T_FREEZE = 15.025;
    function run(b, t) {
      const n = HIST * FS, warm = 2 * FS, out = new Float32Array(n), lv = new Float32Array(n);
      const rel = b.rel * (.5 + time), k = 2 * depth;
      let g1 = 0, g2 = 0, L = 0;
      const a = tau => 1 - Math.exp(-1 / (FS * tau));
      for (let i = -warm; i < n; i++) {
        const tt = t - HIST + (i + 1) / FS;
        L = level(b, tt);
        const dn = L > b.td ? -(L - b.td) * .6 : 0;
        const upv = L < b.tu ? Math.min(14, (b.tu - L) * .7) * Math.min(1, Math.max(0, (L + 66) / 8)) : 0;
        const target = Math.max(-12, Math.min(12, k * (up * upv + down * dn)));
        g1 += (target - g1) * a(target < g1 ? b.att : rel);
        g2 += (g1 - g2) * a(g1 < g2 ? b.att : rel);
        if (i >= 0) { out[i] = g2; lv[i] = L; }
      }
      return { hist: out, lv, g: g2, L };
    }

    const X0 = compact ? 26 : 40;
    const X1 = W - 6;
    const BW = (X1 - X0) / 3;
    const Y0 = Math.round(H * 0.52);
    const PX = (H - (compact ? 48 : 68)) / 24;
    const Y = db => Y0 - db * PX;
    const LAD = compact ? Math.max(24, Math.round(BW * 0.26)) : 58;
    const MW = compact ? 4 : 6;
    const PAD = compact ? 6 : 12;
    const GAP = compact ? 5 : 10;
    const bx = i => X0 + BW * i;
    const geo = i => {
      const r = Math.round(bx(i + 1)) - PAD, mx = r - MW, lx = mx - GAP - LAD;
      return { tx0: Math.round(bx(i)) + PAD, tx1: lx - 3, lx, mx };
    };

    const LIFT = [255, 243, 224], CUT = [255, 176, 46], NEUT = [214, 219, 225], UNLIT = '#121417';

    // Grid
    for (const d of [12, 6, -6, -12]) {
      g.fillStyle = Math.abs(d) === 12 ? 'rgba(255,255,255,.06)' : 'rgba(255,255,255,.04)';
      g.fillRect(X0 - 4, Y(d), X1 - X0 + 4, 1);
    }
    g.fillStyle = '#000'; g.fillRect(X0 - 4, Y0 + 1, X1 - X0 + 4, 1);
    g.fillStyle = 'rgba(255,255,255,.2)'; g.fillRect(X0 - 4, Y0, X1 - X0 + 4, 1);
    g.fillStyle = 'rgba(255,255,255,.09)';
    for (let i = 1; i < 3; i++) g.fillRect(Math.round(bx(i)), 6, 1, H - 24);

    const results = BANDS.map(b => run(b, T_FREEZE));

    results.forEach((r, i) => {
      const { tx0, tx1, lx, mx } = geo(i), w = Math.max(12, tx1 - tx0), h = r.hist, n = h.length;
      const mn = new Float32Array(w), mxv = new Float32Array(w);
      for (let x = 0; x < w; x++) {
        const s0 = Math.floor(x / w * n), s1 = Math.max(s0 + 1, Math.floor((x + 1) / w * n));
        let lo = 1e9, hi = -1e9;
        for (let s = s0; s < s1; s++) { const v = h[Math.min(n - 1, s)]; if (v < lo) lo = v; if (v > hi) hi = v; }
        mn[x] = lo; mxv[x] = hi;
      }
      const fade = x => { const u = x / Math.max(1, w - 1); return Math.min(1, u * 6) * (.18 + .82 * Math.pow(u, 1.2)); };
      for (let x = 0; x + 2 <= w; x += 3) {
        const hi = Math.max(mxv[x], mxv[x + 1]), lo = Math.min(mn[x], mn[x + 1]), f = fade(x + 1);
        for (const [v, c, a1] of [[hi, LIFT, .85], [lo, CUT, .85]]) {
          if (c === LIFT ? v <= .05 : v >= -.05) continue;
          const ye = Y(v), gr = g.createLinearGradient(0, Y0, 0, ye);
          gr.addColorStop(0, rgba(c, .1 * f)); gr.addColorStop(.55, rgba(c, a1 * .5 * f)); gr.addColorStop(1, rgba(c, a1 * f));
          g.fillStyle = gr;
          if (c === LIFT) g.fillRect(tx0 + x, ye, 2, Y0 - ye); else g.fillRect(tx0 + x, Y0 + 1, 2, ye - Y0 - 1);
        }
      }
      // Crisp top ridge
      for (let x = 0; x < w; x++) {
        const f = fade(x), lo = mn[x], hi = mxv[x];
        for (const [c, a, b2] of [[LIFT, Math.max(0, lo), hi], [CUT, Math.min(0, hi), lo]]) {
          if (c === LIFT ? b2 <= .05 : b2 >= -.05) continue;
          let y0 = Math.min(Y(a), Y(b2)), y1 = Math.max(Y(a), Y(b2));
          if (y1 - y0 < 1.3) { const m = (c === LIFT ? Y(b2) + .65 : Y(b2) - .65); y0 = m - .65; y1 = m + .65; }
          g.fillStyle = rgba(c, .92 * f); g.fillRect(tx0 + x, y0, 1, y1 - y0);
        }
      }

      // NOW ladder
      const gv = r.g, isUp = gv >= 0, col = isUp ? LIFT : CUT, mag = Math.abs(gv);
      const cellH = Math.max(2, PX - 1.6);
      for (let k = 1; k <= 12; k++) {
        const yu = Y0 - k * PX + 0.8, yd = Y0 + (k - 1) * PX + 1.6;
        g.fillStyle = UNLIT;
        g.beginPath(); g.roundRect(lx, yu, LAD, cellH, 1); g.roundRect(lx, yd, LAD, cellH, 1); g.fill();
        const f = Math.max(0, Math.min(1, mag - (k - 1)));
        if (f > .03) {
          g.shadowColor = rgba(col, .52 * f); g.shadowBlur = 4;
          g.fillStyle = rgba(col, .12 + .88 * f);
          g.beginPath(); g.roundRect(lx, isUp ? yu : yd, LAD, cellH, 1); g.fill();
          g.shadowBlur = 0;
        }
      }

      // Band level meter
      const top = Y(12) + 1, bot = Y(-12), nc = Math.floor((bot - top) / 4), dbc = 60 / Math.max(1, nc);
      const cells = v => (v + 60) / dbc;
      let pk = -99; for (let s = n - FS; s < n; s++) pk = Math.max(pk, r.lv[s]);
      const c0 = cells(r.L), cp = Math.floor(cells(pk));
      for (let k = 0; k < nc; k++) {
        const y = bot - (k + 1) * 4 + 1, f = Math.max(0, Math.min(1, c0 - k));
        g.fillStyle = UNLIT; g.fillRect(mx, y, MW, 3);
        if (f > .03) { g.fillStyle = rgba(NEUT, .12 + .56 * f); g.fillRect(mx, y, MW, 3); }
        else if (k === cp) { g.fillStyle = rgba(NEUT, .62); g.fillRect(mx, y, MW, 3); }
      }
    });

    // Inject crisp HTML overlay labels if requested
    if (labelBox) {
      let lab = '';
      const scaleTicks = compact ? [12, 0, -12] : [12, 6, 0, -6, -12];
      scaleTicks.forEach(d => {
        lab += `<span class="t db num ${d ? '' : 'z'}" style="left:${compact ? 3 : 6}px;top:${Y(d)}px;font-size:${compact ? 10 : 12}px;width:${compact ? 20 : 26}px">${d > 0 ? '+' + d : d < 0 ? '−' + (-d) : 0}</span>`;
      });
      BANDS.forEach((b, i) => {
        const gg = geo(i);
        const gv = results[i].g;
        const v = Math.abs(gv) < .05 ? 0 : gv;
        lab += `<span class="t lg band" style="left:${gg.tx0}px;top:${compact ? 7 : 11}px;font-size:${compact ? 10 : 12}px">${b.name}</span>`;
        lab += `<span class="t gv num ${v > 0 ? 'up' : v < 0 ? 'dn' : ''}" style="left:${gg.lx + LAD}px;top:${compact ? 6 : 9}px;font-size:${compact ? 13 : 18}px">${v > 0 ? '+' : v < 0 ? '−' : ''}${Math.abs(v).toFixed(1)}<span class="u" style="font-size:${compact ? 10 : 12}px">dB</span></span>`;
      });
      [['88', 'Hz'], ['2.5', 'kHz']].forEach(([v, u], i) => {
        lab += `<span class="t hz num" style="left:${Math.round(bx(i + 1))}px;top:${H - (compact ? 15 : 19)}px;font-size:${compact ? 10 : 13}px">${v}<span class="u" style="font-size:${compact ? 9 : 12}px">${u}</span></span>`;
      });
      labelBox.insertAdjacentHTML('beforeend', lab);
    }
  }

  global.BleepFX = { buildKnob, buildFootswitch, drawEchoGlass, drawReverbGlass, drawRingGlass, drawOttGlass };
})(window);
