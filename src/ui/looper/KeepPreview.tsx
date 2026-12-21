import { onCleanup, onMount } from 'solid-js';
import * as tape from '../state/keep-history';
import './keep-preview.css';

export function KeepPreview(props: { stage?: boolean }) {
  let root!: HTMLDivElement;
  let canvas!: HTMLCanvasElement;
  let what!: HTMLSpanElement;

  onMount(() => {
    const ctx = canvas.getContext('2d');
    if (!ctx) return;
    const style = getComputedStyle(canvas);
    const wave = style.color;
    const tick = style.getPropertyValue('--dim').trim();
    const outside = style.getPropertyValue('--surf-3').trim();
    let pending = 0;
    let shown = '';
    let pixel = 1;
    let width = 0;
    let height = 0;

    function schedule() {
      if (!pending) pending = requestAnimationFrame(draw);
    }

    function resize() {
      const dpr = window.devicePixelRatio || 1;
      pixel = Math.max(1, Math.round(dpr));
      width = canvas.width = Math.round(canvas.clientWidth * dpr);
      height = canvas.height = Math.round(canvas.clientHeight * dpr);
      schedule();
    }

    function draw() {
      pending = 0;
      if (!ctx) return;
      const { head, count, first, from, to, barCount: bars, rate, frames, peaks, capacity } = tape;
      const ready = width > 0 && height > 0 && to > from;
      const text = !ready ? '' : bars ? `${bars} ${bars === 1 ? 'bar' : 'bars'}` : `${((to - from) / rate).toFixed(1)} s`;
      if (shown !== text) {
        root.classList.toggle('is-ready', ready);
        what.textContent = text;
        shown = text;
      }
      if (!ready) return;
      ctx.clearRect(0, 0, width, height);

      // A little lead-in and as much after the cut, so the marked stretch stands still while the player
      // reaches for the key. A future boundary stays in view, with no envelope beyond the live edge.
      const pad = (to - from) / 4;
      const left = from - pad;
      const scale = (width - 2 * pixel) / (Math.max(to, Math.min(to + pad, frames[head])) - left);
      const a = pixel + Math.round((from - left) * scale);
      const b = pixel + Math.round((to - left) * scale);
      const mid = Math.round(height * 0.6);
      const depth = height * 0.23;
      let right = pixel + Math.round((frames[head] - left) * scale);
      let i = head;
      for (let n = 1; n < count && frames[i] > first && right > pixel; n++) {
        const prev = (i + capacity - 1) % capacity;
        const x = pixel + Math.round((Math.max(left, first, frames[prev]) - left) * scale);
        const h = Math.round(depth * Math.sqrt(Math.min(1, peaks[i])));
        if (h > 0 && x < width) {
          // Overlap collapsed bins by one device pixel to retain short attacks.
          const edge = Math.max(right, x + 1);
          ctx.fillStyle = outside;
          if (x < a || edge > b) ctx.fillRect(x, mid - h, edge - x, h * 2);
          if (edge > a && x < b) {
            ctx.fillStyle = wave;
            ctx.fillRect(Math.max(a, x), mid - h, Math.min(edge, b) - Math.max(a, x), h * 2);
          }
        }
        right = x;
        i = prev;
      }

      const y = Math.round(height * 0.91);
      const top = Math.round(height * 0.34);
      ctx.fillStyle = tick;
      ctx.fillRect(a, top, pixel, y - top);
      ctx.fillRect(b - pixel, top, pixel, y - top);
      ctx.globalAlpha = 0.58;
      ctx.fillRect(a, y, b - a, pixel);
      const step = (b - a) / bars;
      if (step >= 5 * pixel) {
        for (let bar = 1; bar < bars; bar++) {
          ctx.fillRect(a + Math.round(bar * step), y - 4 * pixel, pixel, 4 * pixel);
        }
      }
      ctx.globalAlpha = 1;
    }

    tape.previews.add(schedule);
    const observer = new ResizeObserver(resize);
    observer.observe(canvas);
    window.addEventListener('resize', resize);
    onCleanup(() => {
      tape.previews.delete(schedule);
      observer.disconnect();
      window.removeEventListener('resize', resize);
      cancelAnimationFrame(pending);
    });
  });

  return (
    <div ref={root} class="keep-preview" classList={{ 'keep-preview--stage': props.stage }}>
      <canvas ref={canvas} aria-hidden="true" />
      <span class="keep-preview__line">
        <kbd class="lp-lane__key">ENTER</kbd>keeps <span ref={what} />
      </span>
    </div>
  );
}
