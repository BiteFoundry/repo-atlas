// 11-1 클릭 측정 스크립트. 데스크톱 앱의 REPO_ATLAS_PROBE로 넘김(앱이 `await (...)`로 감싸므로 식 하나여야 함).
// 첫 인자: 'gap'(지도가 뜬 뒤 1.5초, 클릭 사이 400ms) 또는 'nowait'(쉬지 않고 바로). 둘째 인자: 지도마다 클릭 수.
// 클릭 하나 = 노드 가운데에 pointerdown, pointerup을 보내고 requestAnimationFrame 두 번까지의 시간(ms).
((MODE, N) => (async () => {
  const wait = ms => new Promise(r => setTimeout(r, ms)), now = () => Math.round(performance.now());
  const raf2 = () => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
  const out = { mode: MODE };
  for (let i = 0; i < 1800 && !document.querySelector('#catalog button.cmd'); i++) await wait(50);
  out.catalog = now();
  const lm = document.querySelector('#loadmsg'); if (lm && !lm.hidden) out.err = lm.textContent;
  const errs = []; addEventListener('error', e => errs.push(String(e.message)));
  const click = async g => {
    const r = g.getBoundingClientRect(), o = { bubbles: true, button: 0, clientX: r.left + r.width / 2, clientY: r.top + r.height / 2, pointerId: 1, isPrimary: true };
    const s = performance.now();
    g.dispatchEvent(new PointerEvent('pointerdown', o)); g.dispatchEvent(new PointerEvent('pointerup', o));
    await raf2(); return Math.round(performance.now() - s);
  };
  const spread = (a, n) => a.length <= n ? a : Array.from({ length: n }, (_, i) => a[Math.round(i * (a.length - 1) / (n - 1))]);
  let s = performance.now(); document.querySelector('#vt-graph').click();
  for (let i = 0; i < 1000 && !document.querySelector('#gsvg .gn'); i++) await wait(10);
  await raf2(); out.graph = Math.round(performance.now() - s); out.nodes = document.querySelectorAll('#gsvg .gn').length;
  if (MODE === 'gap') await wait(1500);
  const fns = [...document.querySelectorAll('#gsvg .gn')].filter(g => (id => !/^(cmd|more|cr|grp):/.test(id))(g.dataset.id) && !g.classList.contains('sel'));
  out.cmd = [];
  for (const g of spread(fns, N)) { out.cmd.push(await click(g)); if (MODE === 'gap') await wait(400); }
  s = performance.now(); document.querySelector('#gs-all').click();
  for (let i = 0; i < 1000 && !document.querySelector('#gsvg .craten, #gsvg .grpn'); i++) await wait(10);
  await raf2(); out.allOpen = Math.round(performance.now() - s); out.allNodes = document.querySelectorAll('#gsvg .gn').length;
  if (MODE === 'gap') await wait(1500);
  const an = [...document.querySelectorAll('#gsvg .gn')].filter(g => !g.dataset.id.startsWith('cmd:') && !g.dataset.id.startsWith('more:'));
  out.all = [];
  for (const g of spread(an, N)) { out.all.push(await click(g)); if (MODE === 'gap') await wait(400); }
  out.errs = errs;
  return out;
})())('gap', 12)
