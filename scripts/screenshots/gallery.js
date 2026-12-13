// The gallery: one page that shows every capture, grouped by scenario,
// with the variants of a scenario next to each other. It is written into
// the artifact next to the captures and needs nothing but a browser.

import { writeFile } from 'node:fs/promises';
import path from 'node:path';

const STYLE = `
  :root { color-scheme: dark; --ink: #e6e8ee; --muted: #9aa1b2; --line: #2a3040; --bg: #14171f; --panel: #1b1f2a; --accent: #e0a83c; --bad: #ff6b6b; }
  * { box-sizing: border-box; }
  body { margin: 0; background: var(--bg); color: var(--ink); font: 15px/1.45 system-ui, "Segoe UI", sans-serif; }
  header { display: flex; flex-wrap: wrap; gap: .6rem 1.4rem; align-items: baseline; padding: .9rem 1.2rem; border-bottom: 1px solid var(--line); background: var(--panel); position: sticky; top: 0; z-index: 2; }
  header h1 { font-size: 1.05rem; margin: 0; }
  header a { color: var(--accent); }
  header input { margin-inline-start: auto; background: var(--bg); color: var(--ink); border: 1px solid var(--line); border-radius: .5rem; padding: .35rem .7rem; width: 15rem; }
  aside { position: fixed; inset-block: 0; inset-inline-start: 0; width: 17rem; overflow-y: auto; padding: 1rem .8rem 3rem; border-inline-end: 1px solid var(--line); background: var(--panel); }
  aside h2 { font-size: .72rem; text-transform: uppercase; letter-spacing: .08em; color: var(--muted); margin: 1.1rem .4rem .3rem; }
  aside a { display: block; padding: .3rem .5rem; border-radius: .45rem; color: var(--ink); text-decoration: none; font-size: .86rem; }
  aside a:hover { background: #262c3a; }
  aside a.on { background: #303849; color: #fff; }
  aside a.failed { box-shadow: inset 3px 0 0 var(--bad); }
  main { margin-inline-start: 17rem; padding: 1.1rem 1.3rem 4rem; }
  main h2 { margin: 0 0 .2rem; font-size: 1.15rem; }
  .meta { color: var(--muted); font-size: .85rem; margin-bottom: .9rem; }
  .tabs { display: flex; flex-wrap: wrap; gap: .35rem; margin-bottom: .9rem; }
  .tabs button { background: var(--panel); color: var(--ink); border: 1px solid var(--line); border-radius: 999px; padding: .28rem .7rem; font-size: .82rem; cursor: pointer; }
  .tabs button.on { border-color: var(--accent); color: var(--accent); }
  .tabs button.failed { border-color: var(--bad); color: var(--bad); }
  .shot img { max-width: 100%; border: 1px solid var(--line); border-radius: .5rem; background: #000; }
  .strip { display: flex; gap: .6rem; overflow-x: auto; padding: .8rem 0 .3rem; }
  .strip img { height: 7.5rem; border: 1px solid var(--line); border-radius: .35rem; cursor: pointer; }
  .strip img.on { border-color: var(--accent); }
  .problem { background: #2a1717; border: 1px solid var(--bad); border-radius: .5rem; padding: .7rem .9rem; white-space: pre-wrap; font: .84rem/1.5 ui-monospace, monospace; }
  .note { background: #2a2412; border: 1px solid var(--accent); border-radius: .5rem; padding: .6rem .9rem; white-space: pre-wrap; font-size: .84rem; margin-top: .8rem; }
  [hidden] { display: none !important; }
`;

const SCRIPT = `
  const data = JSON.parse(document.getElementById('shots').textContent);
  const byScenario = new Map();
  for (const capture of data.captures) {
    if (!byScenario.has(capture.scenario)) byScenario.set(capture.scenario, []);
    byScenario.get(capture.scenario).push(capture);
  }
  const list = document.getElementById('list');
  const stage = document.getElementById('stage');
  const current = { scenario: null, variant: null };

  function label(capture) {
    const v = capture.variant;
    return v.lang + ' \\u00b7 ' + v.family + ' \\u00b7 ' + v.mode + ' \\u00b7 ' + v.size.name;
  }

  function fill(finder) {
    const wanted = finder.value.trim().toLowerCase();
    list.replaceChildren();
    let shown = 0;
    for (const [group, scenarios] of data.groups) {
      const links = [];
      for (const scenario of scenarios) {
        if (wanted && !(scenario.id + ' ' + scenario.title).toLowerCase().includes(wanted)) continue;
        const captures = byScenario.get(scenario.id) ?? [];
        const a = document.createElement('a');
        a.href = '#' + scenario.id;
        a.textContent = scenario.title;
        a.dataset.id = scenario.id;
        if (captures.some((c) => !c.ok)) a.className = 'failed';
        a.onclick = (event) => { event.preventDefault(); show(scenario.id); };
        links.push(a);
        shown += 1;
      }
      if (!links.length) continue;
      const heading = document.createElement('h2');
      heading.textContent = group;
      list.append(heading, ...links);
    }
    list.append(Object.assign(document.createElement('p'), { textContent: shown + ' of ' + data.scenarios.length + ' scenarios', className: 'meta' }));
    mark();
  }

  function mark() {
    for (const a of list.querySelectorAll('a')) a.classList.toggle('on', a.dataset.id === current.scenario);
  }

  function show(id, variantId) {
    const scenario = data.scenarios.find((s) => s.id === id) ?? data.scenarios[0];
    const captures = byScenario.get(scenario.id) ?? [];
    const capture = captures.find((c) => c.variant.id === variantId) ?? captures[0];
    current.scenario = scenario.id;
    current.variant = capture.variant.id;
    if (location.hash !== '#' + scenario.id + '/' + capture.variant.id) history.replaceState(null, '', '#' + scenario.id + '/' + capture.variant.id);
    document.title = scenario.title + ' \\u2014 screenshots';
    stage.replaceChildren();
    stage.append(Object.assign(document.createElement('h2'), { textContent: scenario.title }));
    stage.append(Object.assign(document.createElement('p'), { className: 'meta', textContent: scenario.id + ' \\u00b7 ' + captures.length + ' captures' }));

    const tabs = document.createElement('div');
    tabs.className = 'tabs';
    for (const c of captures) {
      const button = document.createElement('button');
      button.textContent = label(c);
      button.className = (c === capture ? 'on ' : '') + (c.ok ? '' : 'failed');
      button.onclick = () => show(scenario.id, c.variant.id);
      tabs.append(button);
    }
    stage.append(tabs);

    if (capture.ok) {
      const shot = document.createElement('div');
      const image = document.createElement('img');
      image.src = capture.file;
      image.alt = scenario.title + ' \\u2014 ' + label(capture);
      shot.append(image);
      stage.append(shot);
      const open = Object.assign(document.createElement('p'), { className: 'meta' });
      const link = document.createElement('a');
      link.href = capture.file;
      link.target = '_blank';
      link.textContent = 'Open the picture on its own';
      link.style.color = 'var(--accent)';
      open.append(link);
      stage.append(open);
    } else {
      stage.append(Object.assign(document.createElement('div'), { className: 'problem', textContent: capture.error + '\\n\\n' + (capture.details ?? '') }));
    }
    if (capture.console?.length) {
      stage.append(Object.assign(document.createElement('div'), { className: 'note', textContent: 'Written to the console:\\n' + capture.console.join('\\n') }));
    }
    if (capture.notes?.length) {
      stage.append(Object.assign(document.createElement('div'), { className: 'note', textContent: capture.notes.join('\\n') }));
    }

    const strip = document.createElement('div');
    strip.className = 'strip';
    for (const c of captures) {
      if (!c.ok) continue;
      const image = document.createElement('img');
      image.src = c.file;
      image.loading = 'lazy';
      image.alt = label(c);
      image.title = label(c);
      if (c === capture) image.className = 'on';
      image.onclick = () => show(scenario.id, c.variant.id);
      strip.append(image);
    }
    stage.append(strip);
    mark();
    window.scrollTo(0, 0);
  }

  document.addEventListener('keydown', (event) => {
    if (event.target.tagName === 'INPUT') return;
    const index = data.scenarios.findIndex((s) => s.id === current.scenario);
    if (event.key === 'ArrowDown' || event.key === 'j') { event.preventDefault(); show(data.scenarios[Math.min(index + 1, data.scenarios.length - 1)].id); }
    if (event.key === 'ArrowUp' || event.key === 'k') { event.preventDefault(); show(data.scenarios[Math.max(index - 1, 0)].id); }
  });

  const [scenarioId, variantId] = location.hash.slice(1).split('/');
  fill(document.getElementById('finder'));
  document.getElementById('finder').addEventListener('input', (event) => fill(event.target));
  show(scenarioId ?? data.scenarios[0].id, variantId);
`;

/** JSON that cannot end a script element early, whatever it holds. */
function embed(value) {
  return JSON.stringify(value).replace(/</g, '\\u003c');
}

/**
 * Writes `index.html` into `outDir`. `manifest` holds `scenarios`,
 * `groups` (name and scenarios, in order) and `captures`.
 */
export function writeGallery(outDir, manifest) {
  const { scenarios, captures } = manifest;
  const failed = captures.filter((capture) => !capture.ok).length;
  const noisy = captures.filter((capture) => capture.console?.length).length;
  const html = `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Screenshots of the interface</title>
<style>${STYLE}</style>
</head>
<body>
<header>
  <h1>Screenshots of the interface</h1>
  <span>${scenarios.length} scenarios, ${captures.length} captures, ${failed} failed, ${noisy} with console output</span>
  <input id="finder" type="search" placeholder="Find a scenario" autocomplete="off">
</header>
<aside id="list"></aside>
<main id="stage"></main>
<script type="application/json" id="shots">${embed(manifest)}</script>
<script>${SCRIPT}</script>
</body>
</html>
`;
  return writeFile(path.join(outDir, 'index.html'), html);
}
