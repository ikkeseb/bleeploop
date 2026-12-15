import { onCleanup } from 'solid-js';

/** WebKitGTK's wheel animation can hold the text for two frames even when rAF stays steady.
 * Move at a constant rate between notches and finish within 100 ms of the last one. */
export function manualWheel(panel: HTMLDivElement): void {
  const reducedMotion = matchMedia('(prefers-reduced-motion: reduce)');
  let frame: number | undefined;
  let position = 0;
  let target = 0;
  let lastTime = 0;
  let endTime = 0;

  const stop = (): void => {
    if (frame !== undefined) cancelAnimationFrame(frame);
    frame = undefined;
  };

  const advance = (): void => {
    frame = undefined;
    // Yield to tab changes and any scroll from the keyboard, scrollbar or focus.
    if (panel.hidden || reducedMotion.matches || panel.scrollTop !== position) return;
    const now = performance.now();
    const fraction = now >= endTime ? 1 : (now - lastTime) / (endTime - lastTime);
    panel.scrollTop = position + (target - position) * fraction;
    position = panel.scrollTop; // WebKit can round to whole pixels.
    lastTime = now;
    if (fraction < 1 && position !== target) frame = requestAnimationFrame(advance);
  };

  const onWheel = (e: WheelEvent): void => {
    // WebKitGTK reports a notch as ±120. The pixel distance varies with window height.
    // Leave fractional input, gestures and modified wheels to the webview.
    if (!e.cancelable || e.defaultPrevented || e.ctrlKey || e.metaKey || e.altKey || e.shiftKey ||
        e.deltaMode !== 0 || e.deltaX !== 0 || e.deltaZ !== 0 || !Number.isInteger(e.deltaY) || !e.deltaY ||
        !('wheelDeltaY' in e) || e.wheelDeltaY !== -120 * Math.sign(e.deltaY) || reducedMotion.matches) {
      stop();
      return;
    }

    const top = panel.scrollTop;
    if (frame === undefined || top !== position || (target - top) * e.deltaY <= 0) {
      stop();
      position = top;
      target = top;
    }
    target = Math.max(0, Math.min(panel.scrollHeight - panel.clientHeight, target + e.deltaY));
    if (target === top) return;
    e.preventDefault();
    const now = performance.now();
    endTime = now + 100;
    if (frame === undefined) {
      lastTime = now - 8; // Move even when the first frame follows the event immediately.
      frame = requestAnimationFrame(advance);
    }
  };

  panel.addEventListener('wheel', onWheel, { passive: false });
  panel.addEventListener('pointerdown', stop);
  panel.addEventListener('keydown', stop);
  onCleanup(() => {
    stop();
    panel.removeEventListener('wheel', onWheel);
    panel.removeEventListener('pointerdown', stop);
    panel.removeEventListener('keydown', stop);
  });
}
