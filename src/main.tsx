import { render } from 'solid-js/web';
import './app.css';
import { App } from './app.tsx';
import { bootEngine } from './app/boot';
import { installMidiActions } from './app/midi-actions';
import { installFrontendLogPipe } from './platform';

const root = document.getElementById('root');
if (!root) throw new Error('#root element not found');

// A built app's right click would open the web view's own menu, whose Reload takes the screen and the keys away in
// the middle of a take. Text fields keep it for copy and paste; `pnpm dev` keeps it everywhere for Inspect.
if (import.meta.env.PROD) {
  window.addEventListener('contextmenu', (e) => {
    if (!(e.target instanceof Element && e.target.closest('textarea, input:not([type="range"], [type="checkbox"])'))) e.preventDefault();
  });
}

// The engine's boot runs before the first render, which holds the main thread and with it every native answer: the
// device opens while the page draws. The render waits for `bootEngine`'s word that the open is asked, at most
// DRAW_WITHIN_MS (a slow ASIO start, a silent native side); the timer goes first, so whatever throws below, the
// window is drawn. All that starts here lives as long as the document.
const DRAW_WITHIN_MS = 60;
let drawn = false;
const draw = () => {
  if (drawn) return;
  drawn = true;
  render(() => <App />, root);
};
setTimeout(draw, DRAW_WITHIN_MS);
// Then pipe console.error + uncaught errors into the native log, so even a boot failure below is captured in a
// release build (no visible WebView2 console otherwise).
installFrontendLogPipe();
// Native MIDI next, before anything sends: its subscribe answers the input epoch every command and note of this
// page carries (the outbox holds them until then), and natively releases what an earlier page held. Its events,
// what its bindings fire in the UI (`src/app/midi-actions.ts`).
installMidiActions();
bootEngine(draw);
