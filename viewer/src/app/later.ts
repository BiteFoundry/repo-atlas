// Work the first screen does not need, done after it is drawn.
import { createSignal, onCleanup } from 'solid-js';

/** Runs `f` once two more frames are drawn: the first screen, and the one after it, are not held
 * up by it. Without frames (a hidden page) it runs after a second. */
export function afterPaint(f: () => void): () => void {
  let done = false, t = 0;
  const run = () => { if (done) return; done = true; clearTimeout(t); clearTimeout(fallback); f(); };
  const fallback = setTimeout(run, 1000);
  requestAnimationFrame(() => requestAnimationFrame(() => { t = setTimeout(run, 0); }));
  return () => { done = true; clearTimeout(t); clearTimeout(fallback); };
}

/** How many of `total` rows a long list draws: `first` at once, then `step` more after each
 * frame until all are in, so the top shows before the whole list is laid out. Lists of up to
 * `first` rows are drawn whole at once. Made inside a panel's drawing; a redraw stops it. */
export function progressive(total: number, first: number, step: number): () => number {
  if (total <= first) return () => total;
  const [n, setN] = createSignal(first);
  let stop = afterPaint(function more() {
    const next = Math.min(total, n() + step);
    setN(next);
    if (next < total) stop = afterPaint(more);
  });
  onCleanup(() => stop());
  return n;
}
