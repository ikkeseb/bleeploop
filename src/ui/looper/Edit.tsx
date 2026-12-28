import { For, Show, createEffect, createSignal } from 'solid-js';
import { Portal } from 'solid-js/web';
import { runAction } from '../../app/actions';
import { looper } from '../state/audio';
import { stageOpen } from '../stage/stage-store';
import { copyGate, editGate, reverseGate, trimGate, UNDO_TEXT, undoGate, undoText, why, type Gate } from './gates';
import { EscapeCloses, narrow, noEnterRepeat } from './shared';
import { TrimDialog } from './Trim';
import './edit.css';

/**
 * The lane's EDIT key, the last of its fixed columns (FX · MUTE · REV · UNDO · EDIT), and its popover:
 * ⧉ COPY, ↔ WIDE and ✂ TRIM, the lane edits a jam reaches for less often than the four beside it. Each
 * stays its own named action (`src/app/actions.ts`: `copy`, `copyWide`, `halveTrack`), so a pedal or a
 * learned MIDI note reaches it without the popover.
 *
 * The key opens over a committed loop (`editGate`); the empty lane's is disabled with the rest of the
 * cluster (D4). Folded (`narrow`, under 1200 px: looper.css hides the lane's own REV and UNDO keys), the
 * menu leads with ⇄ REV and ↶ UNDO (↷ REDO), the same presses as those keys, and the key opens whenever any of
 * its five rows would act. The popover hangs under the key and
 * lists the three edits, each disabled with the engine's reason where it would be refused. COPY and WIDE
 * send and close; TRIM turns the popover into its bar stepper (`Trim.tsx`). Escape, an outside click or
 * the stage view closes it; a keyboard close hands focus back to the key on the app's behalf
 * (`returnFocus`), so Space after it still arms REC.
 */

type Item = {
  glyph: string;
  word: string;
  hint: string;
  label: (track: number) => string;
  title: string;
  /** UNDO's row alone: its words as they stand now, UNDO's or REDO's, in place of the fields above. */
  text?: typeof undoText;
  gate: (i: number) => Gate;
  /** Sends the edit; none for TRIM, whose bar stepper comes first. */
  run?: (i: number) => void;
};

/** REV and UNDO, the lane's own keys at full width; folded, the menu's first rows. `word` carries the
 * state REV toggles, as the key's lit legend does. They are the named actions (`src/app/actions.ts`), as a
 * pedal reaches them: the engine gates them on the lane named, and the selection stays where the press on
 * the lane put it. */
const FOLDED: readonly Item[] = [
  {
    glyph: '⇄',
    word: 'REV',
    hint: 'reverse or forward, from the loop end',
    label: (t) => `Track ${t} reverse`,
    title: 'Reverse / forward (toggle)',
    gate: reverseGate,
    run: (i) => runAction('reverse', i),
  },
  {
    ...UNDO_TEXT,
    text: undoText,
    gate: undoGate,
    run: (i) => runAction('undo', i),
  },
];

const ITEMS: readonly Item[] = [
  {
    glyph: '⧉',
    word: 'COPY',
    hint: 'to the first empty track',
    label: (t) => `Copy track ${t} to the first empty track`,
    title: 'Copy this track to the first empty track',
    gate: copyGate,
    run: (i) => looper.copy(i),
  },
  {
    glyph: '↔',
    word: 'WIDE',
    hint: 'a copy 20 ms behind, the other side',
    label: (t) => `Copy track ${t} wide to the first empty track`,
    title: 'Copy wide: the copy plays 20 ms behind, panned to the other side',
    gate: copyGate,
    run: (i) => looper.copyWide(i),
  },
  {
    glyph: '✂',
    word: 'TRIM',
    hint: 'keep the first bars, repeat them',
    label: (t) => `Trim track ${t}`,
    title: 'Keep the first bars and repeat them across the loop (undo gives the whole loop back)',
    gate: trimGate,
  },
];

export function Edit(props: { index: number; returnFocus?: (el: HTMLElement | undefined) => void }) {
  const [view, setView] = createSignal<'menu' | 'trim' | null>(null);
  const track = props.index + 1;
  const id = `lf-edit-popover-${props.index}`;
  const anchor = `--lf-edit-${props.index}`; // edit.css
  const items = () => (narrow() ? [...FOLDED, ...ITEMS] : ITEMS);
  // Folded, the key opens while any row would act (REV and UNDO need no committed loop's edits).
  const gate = (): Gate => {
    const g = editGate(props.index);
    return g.ok || !narrow() || !FOLDED.some((item) => item.gate(props.index).ok) ? g : { ok: true };
  };
  let trigger: HTMLButtonElement | undefined;
  const close = (keyboard: boolean) => {
    setView(null);
    if (keyboard) props.returnFocus?.(trigger);
  };
  // The stage view hides the lanes, and a lane cleared or re-recorded under the popover leaves nothing to
  // edit: the popover goes with them.
  createEffect(() => {
    if (view() !== null && (stageOpen() || !gate().ok)) setView(null);
  });
  // An edit whose gate closes under the open menu while it has the focus (a pedal starts an overdub, a
  // copy fills the last empty lane) disables its row, and a disabled button drops the focus to the page,
  // out of the lane. The menu closes as a keyboard close does: the focus goes back to the lane's EDIT, on
  // the app's behalf, so Space there still arms REC.
  let panel: HTMLDivElement | undefined;
  // Each view takes the focus as it opens.
  createEffect(() => {
    if (view()) queueMicrotask(() => panel?.focus());
  });
  createEffect(() => {
    for (const item of items()) item.gate(props.index);
    const el = document.activeElement;
    if (el instanceof HTMLButtonElement && el.disabled && panel?.contains(el) && view() === 'menu') close(true);
  });

  const press = (item: Item, e: MouseEvent) => {
    if (!item.gate(props.index).ok) return;
    if (!item.run) return setView('trim');
    item.run(props.index);
    close(e.detail === 0);
  };

  return (
    <>
      <button
        ref={trigger}
        class="k-key k-key--mo lp-pb lp-pb--edit"
        classList={{ 'is-open': view() !== null }}
        style={{ 'anchor-name': anchor }}
        disabled={!gate().ok}
        aria-label={`Edit track ${track}`}
        aria-haspopup="dialog"
        aria-expanded={view() !== null}
        aria-controls={id}
        title={why(gate()) ?? (narrow() ? `Reverse, ${undoText(props.index).word.toLowerCase()}, copy, copy wide or trim this track` : 'Copy, copy wide or trim this track')}
        onKeyDown={noEnterRepeat}
        onClick={() => setView((v) => (v === null ? 'menu' : null))}
      >
        EDIT
      </button>
      <Show when={view()}>
        <EscapeCloses close={() => close(true)} />
        <Portal>
          <div class="settings-popover__backdrop" onClick={() => close(false)}>
            <div
              class="edit-popover"
              style={{ 'position-anchor': anchor }}
              id={id}
              role="dialog"
              aria-label={`${view() === 'trim' ? 'Trim' : 'Edit'} track ${track}`}
              tabindex={-1}
              ref={panel}
              onClick={(e) => e.stopPropagation()}
            >
              <Show when={view() === 'menu'} fallback={<TrimDialog index={props.index} panel={() => panel} done={close} />}>
                <div class="edit">
                  <For each={items()}>
                    {(item) => {
                      const g = () => item.gate(props.index);
                      const text = () => item.text?.(props.index) ?? item;
                      // The hint reads on from the word ("COPY to the first empty track"), a refusal too.
                      const hint = () => {
                        const r = g();
                        return r.ok ? text().hint : r.reason;
                      };
                      return (
                        <button
                          class="edit__item"
                          classList={{ 'is-on': item.word === 'REV' && looper.track(props.index)().reversed }}
                          aria-pressed={item.word === 'REV' ? looper.track(props.index)().reversed : undefined}
                          disabled={!g().ok}
                          aria-label={text().label(track)}
                          title={g().ok ? text().title : undefined}
                          onClick={(e) => press(item, e)}
                        >
                          <span class="edit__word">
                            <span class="edit__glyph" aria-hidden="true">
                              {text().glyph}
                            </span>
                            {text().word}
                          </span>
                          <span class="edit__hint">{hint()}</span>
                        </button>
                      );
                    }}
                  </For>
                </div>
              </Show>
            </div>
          </div>
        </Portal>
      </Show>
    </>
  );
}
