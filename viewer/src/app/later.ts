// Work the first screen does not need, done after it is drawn.
import { createSignal, onCleanup } from 'solid-js';

/** When the last click or key press came: background work waits until input has been quiet. */
let lastInput = -Infinity;
for (const ev of ['pointerdown', 'click', 'keydown']) addEventListener(ev, () => { lastInput = performance.now(); }, { capture: true, passive: true });
/** How long background work waits after input. A click is often followed by more (the map opens,
 * then a node is picked), and a step of the command list takes 30-40ms on 56,000 functions. */
const QUIET = 1000;

/** Runs `f` once two more frames are drawn: the first screen, and the one after it, are not held
 * up by it. Without frames (a hidden page) it runs after a second. With `background`, it also
 * waits until no click or key press has come for a second, so that a step of a long list does not
 * land between a click and the frames that show its answer. */
export function afterPaint(f: () => void, background = false): () => void {
  let done = false, t = 0;
  const run = () => {
    if (done) return;
    const wait = background ? lastInput + QUIET - performance.now() : 0;
    if (wait > 0) { clearTimeout(t); t = setTimeout(run, wait); return; }
    done = true; clearTimeout(t); clearTimeout(fallback); f();
  };
  const fallback = setTimeout(run, 1000);
  requestAnimationFrame(() => requestAnimationFrame(() => { t = setTimeout(run, 0); }));
  return () => { done = true; clearTimeout(t); clearTimeout(fallback); };
}

/** How many of `total` rows a long list draws: `first` at once, then `step` more after each
 * frame until all are in, so the top shows before the whole list is laid out. Lists of up to
 * `first` rows are drawn whole at once. Made inside a panel's drawing; a redraw stops it. A
 * `background` list (one the click being answered did not ask for) steps aside for input. */
export function progressive(total: number, first: number, step: number, background = false): () => number {
  if (total <= first) return () => total;
  const [n, setN] = createSignal(first);
  let stop = afterPaint(function more() {
    const next = Math.min(total, n() + step);
    setN(next);
    if (next < total) stop = afterPaint(more, background);
  }, background);
  onCleanup(() => stop());
  return n;
}
