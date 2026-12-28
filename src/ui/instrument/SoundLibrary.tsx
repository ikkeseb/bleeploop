import { For, Show, createMemo, createSignal, onMount } from 'solid-js';
import type { PluginDescriptor } from '../../platform';
import { SYNTHS } from '../state/instruments';
import { pluginDescriptorKey, pluginPickerLabel } from '../state/plugin-descriptor';
import {
  currentSound, loadSoundNames, soundLabel, recallSound, recentSources, rememberSource, replacedDetail, saveSound,
  soundBusy, soundError, sounds, soundTracks, undoReplaced,
} from '../state/sounds';
import './sound-library.css';

interface Source {
  key: string;
  name: string;
  label: string;
  group: string;
  path?: string;
  pick?: () => void;
}

// Two headings: a synth picked for an effect takes the guitar's place at the chain's head.
const BUILTIN_FX = 'Built-in effects';
const BUILTIN_SYNTHS = 'Built-in synths';
const isBuiltin = (group: string) => group === BUILTIN_FX || group === BUILTIN_SYNTHS;

// One peer suffices for the picker label, preferring a collision in the same parent folder.
// Index both so even large libraries of same-name plugins only take two passes.
function pluginSources(plugins: readonly PluginDescriptor[], chain: boolean): Source[] {
  const names = new Set<string>();
  const clashes = new Set<string>();
  const peers = new Map<string, PluginDescriptor[]>();
  function index(key: string, p: PluginDescriptor) {
    const pair = peers.get(key);
    if (!pair) peers.set(key, [p]);
    else if (pair.length === 1) pair.push(p);
  }
  const indexed = plugins.map((p) => {
    if (names.has(p.name)) clashes.add(p.name);
    names.add(p.name);
    const base = JSON.stringify([p.name, p.format]);
    const folder = JSON.stringify([p.name, p.format, p.path.split(/[\\/]/).filter(Boolean).at(-2) ?? p.path]);
    index(base, p);
    index(folder, p);
    return { p, base, folder };
  });
  return indexed.map(({ p, base, folder }) => {
    const siblings = peers.get(folder)!;
    const label = pluginPickerLabel(p, siblings.length > 1 ? siblings : peers.get(base)!);
    return {
      key: pluginDescriptorKey(p),
      name: chain || clashes.has(p.name) ? label : p.name,
      label,
      path: p.path,
      group: p.isEffect === true ? 'Effects' : p.isEffect === false ? 'Instruments' : 'Other plugins',
    };
  }).sort((a, b) => a.name.localeCompare(b.name));
}

export function SoundLibrary(props: {
  slot: 0 | 1;
  plugins: readonly PluginDescriptor[];
  current: string;
  pick: (key: string) => void;
  close: () => void;
  chain?: boolean;
  effects?: { name: string; pick: () => void }[];
  synths?: boolean;
}) {
  let search!: HTMLInputElement;
  const saveHint = `save-sound-hint-${props.slot}`;
  const loadHint = `load-sound-hint-${props.slot}`;
  const [query, setQuery] = createSignal('');
  const [naming, setNaming] = createSignal(false);
  onMount(loadSoundNames);

  const active = createMemo(() => currentSound(props.slot)?.id);
  const saved = createMemo(() => sounds().filter((s) => `${s.name} ${s.detail}`.toLowerCase().includes(query())));
  const catalog = createMemo(() => {
    const entries = pluginSources(props.plugins, !!props.chain);
    for (const { name, pick } of props.effects ?? []) {
      entries.push({ name, label: name, key: `effect:${name}`, pick, group: BUILTIN_FX });
    }
    if (props.synths !== false) {
      for (const { name, id } of SYNTHS) entries.push({ name, label: name, key: id, group: BUILTIN_SYNTHS });
    }
    if (!props.chain) entries.push({ name: 'Off', label: 'Off', key: 'off', group: BUILTIN_SYNTHS });
    return new Map(entries.map((s) => [s.key, s]));
  });
  // Keep each section mounted as the query narrows, so matching buttons keep their identity.
  const groups = createMemo(() => {
    const remaining = new Map(catalog());
    const result = new Map<string, Source[]>();
    for (const title of ['Recent', 'Effects', 'Instruments', 'Other plugins', BUILTIN_FX, BUILTIN_SYNTHS]) {
      result.set(title, []);
    }
    for (const key of recentSources()) {
      const source = remaining.get(key);
      if (source) result.get('Recent')!.push(source);
      remaining.delete(key);
    }
    for (const source of remaining.values()) {
      const rows = result.get(source.group)!;
      if (source.key === props.current && !isBuiltin(source.group)) rows.unshift(source);
      else rows.push(source);
    }
    return result;
  });
  const filtered = createMemo(() => {
    const result = new Map<string, Source[]>();
    for (const [title, rows] of groups()) {
      const matches = rows.filter((s) => `${s.label} ${s.group}`.toLowerCase().includes(query()));
      if (matches.length) result.set(title, matches);
    }
    return result;
  });

  function choose(s: Source) {
    if (s.key !== 'off') rememberSource(s.key);
    if (s.pick) s.pick();
    else props.pick(s.key);
    props.close();
  }

  function keyDown(e: KeyboardEvent & { currentTarget: HTMLDivElement }) {
    // The chain menu owns Tab in either direction, including from its search field.
    if ((props.chain && e.key === 'Tab') || (e.key === 'Escape' && !naming())) return;
    e.stopPropagation();
    if (e.isComposing) return;
    if (e.key === 'Escape') {
      e.preventDefault();
      setNaming(false);
      search.focus();
    }
    // The chain menu opens with its first source focused. A name typed there is a search: left on the source, its
    // first Space would add that source to the chain.
    if (e.key.length === 1 && e.key !== ' ' && !e.ctrlKey && !e.altKey && !e.metaKey && !(e.target instanceof HTMLInputElement)) search.focus();
    if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return;
    const items = [...e.currentTarget.querySelectorAll<HTMLElement>('input, button:not(:disabled)')];
    const index = items.indexOf(document.activeElement as HTMLElement);
    e.preventDefault();
    items[(index + (e.key === 'ArrowDown' ? 1 : -1) + items.length) % items.length].focus();
  }

  return (
    <div class="sound-library" onKeyDown={keyDown} aria-busy={soundBusy()}>
      <input
        ref={search}
        type="search"
        placeholder="Find a sound or a plugin"
        aria-label="Find a sound or a plugin"
        onInput={(e) => {
          setNaming(false);
          setQuery(e.currentTarget.value.trim().toLowerCase());
        }}
      />
      <Show when={soundError()}>{(error) => <div role="alert">{error()}</div>}</Show>
      <div class="sound-library__columns">
        <div>
          <div class="sound-library__heading">
            <h4>My sounds</h4>
            <Show when={props.chain}>
              <span id={loadHint}>Loading replaces the whole chain in slot {props.slot === 0 ? 'A' : 'B'}</span>
            </Show>
          </div>
          <Show when={currentSound(props.slot) && soundLabel(props.slot) !== currentSound(props.slot)?.name}>
            <p class="sound-library__hint">* Edited since saving. Loading recalls the saved settings.</p>
          </Show>
          <Show when={!query() && replacedDetail(props.slot)}>
            {(detail) => (
              <button
                class="sound-library__row sound-library__undo"
                disabled={soundBusy()}
                onClick={async () => {
                  search.focus({ preventScroll: true });
                  if (await undoReplaced(props.slot)) props.close();
                }}
              >
                <span>↶ UNDO</span>
                <small>Brings back {detail()}, not saved</small>
              </button>
            )}
          </Show>
          <For each={saved()} fallback={<p>{query() ? 'No sound by that name' : 'No saved sounds yet'}</p>}>
            {(sound) => {
              const tracks = createMemo(() => soundTracks(sound.id));
              return (
                <button
                  class="sound-library__row"
                  aria-describedby={props.chain ? loadHint : undefined}
                  aria-current={active() === sound.id}
                  disabled={soundBusy()}
                  onClick={async () => {
                    search.focus({ preventScroll: true });
                    if (await recallSound(props.slot, sound.id)) props.close();
                  }}
                >
                  <span>{sound.name}</span>
                  <small>{sound.detail}</small>
                  <Show when={tracks().length}>
                    <em>on {tracks().length === 1 ? 'track' : 'tracks'} {tracks().join(', ')}</em>
                  </Show>
                </button>
              );
            }}
          </For>
          <Show when={!query()}>
            <p class="sound-library__hint" id={saveHint}>
              {props.chain
                ? 'Saves the whole chain, its settings and the slot level.'
                : 'Saves the source, plugin settings and level. Shared input effects stay as they are.'}
            </p>
            <Show when={naming()} fallback={
              <button class="sound-library__save" aria-describedby={saveHint} disabled={soundBusy()} onClick={() => setNaming(true)}>
                <span aria-hidden="true">+</span>Save the sound I have now
              </button>
            }>
              <input
                ref={(el) => queueMicrotask(() => el.focus())}
                aria-label="Name this sound"
                aria-describedby={saveHint}
                placeholder="Name this sound, then Enter"
                maxlength={24}
                readOnly={soundBusy()}
                onKeyDown={async (e) => {
                  if (e.key !== 'Enter' || e.isComposing || e.repeat || soundBusy()) return;
                  e.preventDefault();
                  const name = e.currentTarget.value.trim();
                  if (name && await saveSound(props.slot, name)) props.close();
                }}
              />
            </Show>
          </Show>
        </div>
        <div role={props.chain ? 'menu' : undefined} aria-label="Sound sources">
          <For each={[...filtered().keys()]} fallback={<p>{query() ? 'No matching sources' : 'No sources available'}</p>}>
            {(title) => (
              <section>
                <h4>{title}</h4>
                <div classList={{ 'sound-library__keys': isBuiltin(title) }}>
                  <For each={filtered().get(title)}>
                    {(s) => (
                      <button
                        class={isBuiltin(title) ? 'sound-library__key' : 'sound-library__row sound-library__source'}
                        role={props.chain ? 'menuitem' : undefined}
                        title={s.path}
                        aria-current={s.key === props.current}
                        disabled={soundBusy()}
                        onClick={() => choose(s)}
                      >
                        <span>{s.name}</span>
                      </button>
                    )}
                  </For>
                </div>
              </section>
            )}
          </For>
        </div>
      </div>
    </div>
  );
}
