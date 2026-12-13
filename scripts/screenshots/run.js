// The screenshot run: serves the built frontend, starts one headless
// browser per worker, plays every scenario for every variant, and writes
// the captures with a gallery page, a manifest and a summary.
//
// Usage, after `npm run build`:
//   node scripts/screenshots/run.js [--dist dist] [--out dist-screenshots]
//                                   [--workers 3] [--only <part of a scenario id>]
//
// The exit status is 1 when a capture failed or a page wrote an error to
// the console, so CI fails on it.

import { availableParallelism, tmpdir } from 'node:os';
import process from 'node:process';
import { mkdir, mkdtemp, readdir, rm, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launchBrowser, sleep } from './cdp.js';
import { writeGallery } from './gallery.js';
import { Page, READY_DEFAULT } from './page.js';
import { SCENARIOS } from './scenarios.js';
import { startServer } from './serve.js';
import { readFamilies, variantsFor } from './variants.js';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '../..');

function options(argv) {
  const parsed = { dist: 'dist', out: 'dist-screenshots', workers: Math.max(1, Math.min(4, (availableParallelism() ?? 2) - 1)), only: '' };
  for (let i = 0; i < argv.length; i += 2) {
    const name = argv[i];
    const value = argv[i + 1];
    if (name === '--dist') parsed.dist = value;
    else if (name === '--out') parsed.out = value;
    else if (name === '--workers') parsed.workers = Math.max(1, Number(value) || 1);
    else if (name === '--only') parsed.only = value;
    else throw new Error(`Unknown argument ${name}.`);
  }
  return parsed;
}

/** One capture: the scenario played in the variant, or why it could not be. */
async function capture(page, scenario, variant, origin) {
  await page.setSize({ ...variant.size, colorScheme: variant.colorScheme });
  await page.setPreferences({
    lang: variant.lang,
    family: variant.family,
    mode: variant.mode,
    fontSize: variant.fontSize,
  });
  await page.open(`${origin}/?preview=${scenario.scene ?? 'library'}`);
  await page.waitFor(scenario.ready ?? READY_DEFAULT, { timeoutMs: 8000 });
  // What the first answers set in motion: the sharing banner, the statistics.
  await sleep(350);
  for (const step of scenario.steps) await page.step(step);
  for (const selector of scenario.expect ?? []) await page.waitFor(selector, { timeoutMs: 2500 });
  if (scenario.focused) {
    const focused = await page.evaluate(
      `document.activeElement === document.querySelector(${JSON.stringify(scenario.focused)})`,
    );
    if (!focused) throw await page.describe(`${scenario.focused} does not have the focus.`, scenario.focused);
  }
  await sleep(scenario.settle ?? 300);
  await page.hideExtras({ keepBanner: scenario.banner });
  const file = `shots/${scenario.id}/${variant.id}.png`;
  await page.screenshot(path.join(page.outDir, file));
  return { file, console: page.errors.slice(0, 5), warnings: page.warnings.slice(0, 3), notes: page.notes.slice(0, 3) };
}

/** Plays the queue with one browser; a browser that dies is replaced. */
async function worker(queue, captures, context) {
  const alive = () => context.browser.client.socket.readyState === 1;
  const stop = async () => {
    if (context.browser) await context.browser.close();
    context.browser = undefined;
  };
  context.launch = async () => {
    await stop();
    context.browser = await launchBrowser();
    context.page = new Page(context.browser.client);
    context.page.outDir = context.outDir;
    context.page.sampleFiles = context.sampleFiles;
    await context.page.start();
  };
  for (let task; (task = queue.shift()); ) {
    const started = Date.now();
    try {
      if (!context.browser) await context.launch();
      const taken = await capture(context.page, task.scenario, task.variant, context.origin);
      captures.push({ scenario: task.scenario.id, variant: task.variant, ok: true, ms: Date.now() - started, ...taken });
      context.progress();
    } catch (error) {
      captures.push({
        scenario: task.scenario.id,
        variant: task.variant,
        ok: false,
        ms: Date.now() - started,
        error: error.message,
        details: describe(error),
        console: context.page?.errors.slice(0, 5) ?? [],
        notes: context.page?.notes.slice(0, 5) ?? [],
      });
      context.progress();
      if (!context.browser || !alive()) await stop();
    }
  }
  await stop();
}

function describe(error) {
  if (!error.page) return '';
  const { page } = error;
  const lines = [];
  if (page.path) lines.push(`page: ${page.path}`);
  if (page.errorCard) lines.push(`error card: ${page.errorCard}`);
  if (page.modal) lines.push(`dialog: ${page.modal}`);
  lines.push(`file rows on the page: ${page.fileRows}`);
  if (page.toasts?.length) lines.push(`messages: ${page.toasts.join(' | ')}`);
  if (page.console?.length) lines.push(`console: ${page.console.join(' | ')}`);
  return lines.join('\n');
}

function summary(scenarios, captures, seconds) {
  const failed = captures.filter((c) => !c.ok);
  const noisy = captures.filter((c) => c.ok && c.console.length);
  const taken = captures.length - failed.length;
  const groups = [...new Set(scenarios.map((s) => s.group))];
  const lines = [
    '## Screenshots of the interface',
    '',
    `**${scenarios.length} scenarios, ${captures.length} captures: ${taken} taken, ${failed.length} failed, ${noisy.length} with console errors** in ${seconds} s.`,
    '',
    'Download the `screenshots` artifact of this run and open `index.html` in a browser.',
    '',
    '| Area | Scenarios | Captures | Failed |',
    '|---|---:|---:|---:|',
  ];
  for (const group of groups) {
    const ids = new Set(scenarios.filter((s) => s.group === group).map((s) => s.id));
    const own = captures.filter((c) => ids.has(c.scenario));
    lines.push(`| ${group} | ${ids.size} | ${own.length} | ${own.filter((c) => !c.ok).length} |`);
  }
  lines.push('');
  if (failed.length) {
    lines.push('<details>', `<summary>${failed.length} captures that failed</summary>`, '', '<pre>');
    for (const c of failed.slice(0, 40)) {
      lines.push(`${c.scenario}  ${c.variant.id}`, `  ${c.error}`, ...(c.details ? [c.details] : []), '');
    }
    lines.push('</pre>', '', '</details>', '');
  }
  if (noisy.length) {
    lines.push('<details>', `<summary>${noisy.length} captures where the page wrote to the console</summary>`, '', '<pre>');
    for (const c of noisy.slice(0, 40)) lines.push(`${c.scenario}  ${c.variant.id}`, ...c.console.map((line) => `  ${line}`), '');
    lines.push('</pre>', '', '</details>', '');
  }
  return lines.join('\n');
}

async function main() {
  const config = options(process.argv.slice(2));
  const families = await readFamilies(path.join(root, 'src/theme.ts'));
  const scenarios = SCENARIOS.filter((scenario) => scenario.id.includes(config.only)).map((scenario) => ({
    ...scenario,
    steps: scenario.steps ?? [],
  }));
  const ids = scenarios.map((s) => s.id);
  const duplicated = ids.filter((id, i) => ids.indexOf(id) !== i);
  if (duplicated.length) throw new Error(`Scenario ids used twice: ${duplicated.join(', ')}`);

  // The captures go into an empty folder; an existing one is never overwritten.
  const outDir = path.resolve(root, config.out);
  if (outDir === root || !outDir.startsWith(`${root}${path.sep}`)) {
    throw new Error(`--out must name a folder inside the repository, not ${outDir}`);
  }
  const existing = await readdir(outDir).catch(() => []);
  if (existing.length) {
    throw new Error(`${config.out} already holds ${existing.length} entries; the captures are written into an empty folder.`);
  }
  await mkdir(outDir, { recursive: true });

  // Files to drop on the page in the one scenario that drops any.
  const dropFolder = await mkdtemp(path.join(tmpdir(), 'darspack-drop-'));
  const sampleFiles = [];
  for (const name of ['جزوه ریاضی فصل ۱.pdf', 'اسکن 0021.jpg']) {
    const file = path.join(dropFolder, name);
    await writeFile(file, 'sample');
    sampleFiles.push(file);
  }

  const server = await startServer(path.resolve(root, config.dist));
  const queue = scenarios.flatMap((scenario) =>
    variantsFor(scenario, families).map((variant) => ({ scenario, variant })),
  );
  const captures = [];
  let done = 0;
  let failures = 0;
  const started = Date.now();
  const context = {
    origin: server.origin,
    outDir,
    sampleFiles,
    progress() {
      done += 1;
      const ok = captures.at(-1).ok;
      failures += ok ? 0 : 1;
      if (done % 25 === 0 || done === queue.length) {
        const seconds = Math.round((Date.now() - started) / 1000);
        process.stdout.write(`${done}/${queue.length} captured, ${failures} failed, ${seconds} s\n`);
      }
      return ok;
    },
  };
  const workers = Array.from({ length: Math.min(config.workers, queue.length) }, () => {
    const own = { ...context };
    return worker(queue, captures, own);
  });
  await Promise.all(workers);
  await server.close();
  await rm(dropFolder, { recursive: true, force: true });

  const order = new Map(scenarios.map((s, i) => [s.id, i]));
  captures.sort((a, b) => order.get(a.scenario) - order.get(b.scenario));
  const groups = [...new Set(scenarios.map((s) => s.group))].map((group) => [
    group,
    scenarios.filter((s) => s.group === group).map(({ id, title }) => ({ id, title })),
  ]);
  const manifest = { scenarios: scenarios.map(({ id, title, group }) => ({ id, title, group })), groups, captures };
  await writeGallery(outDir, manifest);
  await writeFile(path.join(outDir, 'manifest.json'), JSON.stringify(manifest));
  const seconds = Math.round((Date.now() - started) / 1000);
  const report = summary(scenarios, captures, seconds);
  await writeFile(path.join(outDir, 'summary.md'), `${report}\n`);

  process.stdout.write(`\n${scenarios.length} scenarios, ${captures.length} captures, ${failures} failed, ${seconds} s\n`);
  const consoleErrors = captures.filter((c) => c.ok && c.console.length).length;
  if (consoleErrors) process.stdout.write(`${consoleErrors} captures where the page wrote an error to the console\n`);
  process.stdout.write(`Gallery: ${path.join(outDir, 'index.html')}\n`);
  if (failures || consoleErrors) {
    process.stdout.write('\n' + report.slice(0, 12000) + '\n');
    process.exitCode = 1;
  }
}

main().catch((error) => {
  process.stderr.write(`${error.stack ?? error}\n`);
  process.exitCode = 1;
});
