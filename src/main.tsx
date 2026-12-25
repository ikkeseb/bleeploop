import './session/recovery-ahead'; // First: it asks for the saved jam before the rest of the app runs.
import { render } from 'solid-js/web';
import './app.css';
import { App } from './app.tsx';

const root = document.getElementById('root');
if (!root) throw new Error('#root element not found');

// A built app's right click would open the web view's own menu, whose Reload takes the screen and the keys away in
// the middle of a take. Text fields keep it for copy and paste; `pnpm dev` keeps it everywhere for Inspect.
if (import.meta.env.PROD) {
  window.addEventListener('contextmenu', (e) => {
    if (!(e.target instanceof Element && e.target.closest('textarea, input:not([type="range"], [type="checkbox"])'))) e.preventDefault();
  });
}

render(() => <App />, root);
