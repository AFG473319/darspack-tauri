// A small client for the Chrome DevTools Protocol over WebSocket.
// Node 22 ships `fetch` and `WebSocket`, so nothing is installed for it.
//
// One browser process serves one page: it is started headless with a
// profile folder of its own, and the harness talks to that page's socket.

import { spawn } from 'node:child_process';
import { access, mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';

export const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

const CHROME_CANDIDATES = [
  process.env.CHROME_PATH,
  '/usr/bin/google-chrome',
  '/usr/bin/google-chrome-stable',
  '/usr/bin/chromium',
  '/usr/bin/chromium-browser',
  'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe',
  'C:\\Program Files (x86)\\Google\\Chrome\\Application\\chrome.exe',
  '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
].filter(Boolean);

async function findChrome() {
  for (const candidate of CHROME_CANDIDATES) {
    const present = await access(candidate).then(() => true, () => false);
    if (present) return candidate;
  }
  throw new Error(
    `No Chrome or Chromium was found. Set CHROME_PATH to its executable.\nTried:\n  ${CHROME_CANDIDATES.join('\n  ')}`,
  );
}

/** Waits until `check` returns something other than undefined. */
export async function until(check, { timeoutMs = 15000, everyMs = 50, what = 'a condition' } = {}) {
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    const value = await check();
    if (value !== undefined) return value;
    if (Date.now() > deadline) throw new Error(`Timed out after ${timeoutMs} ms waiting for ${what}.`);
    await sleep(everyMs);
  }
}

/** The commands and events of one open socket. */
export class Client {
  constructor(url) {
    this.socket = new WebSocket(url);
    this.nextId = 1;
    this.pending = new Map();
    this.listeners = new Map();
  }

  open() {
    return new Promise((resolve, reject) => {
      this.socket.addEventListener('open', resolve, { once: true });
      this.socket.addEventListener('error', () => reject(new Error(`Cannot connect to ${url}`)), { once: true });
    }).then(() => {
      this.socket.addEventListener('message', (event) => this.receive(event.data));
    });
  }

  receive(text) {
    const message = JSON.parse(text);
    if (message.id) {
      const waiter = this.pending.get(message.id);
      if (!waiter) return;
      this.pending.delete(message.id);
      if (message.error) waiter.reject(new Error(`${waiter.method}: ${message.error.message}`));
      else waiter.resolve(message.result);
      return;
    }
    for (const listener of this.listeners.get(message.method) ?? []) listener(message.params);
  }

  send(method, params = {}) {
    const id = this.nextId;
    this.nextId += 1;
    this.socket.send(JSON.stringify({ id, method, params }));
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject, method });
      setTimeout(() => {
        if (this.pending.delete(id)) reject(new Error(`${method}: no answer within 30 s`));
      }, 30000).unref();
    });
  }

  on(method, listener) {
    this.listeners.set(method, [...(this.listeners.get(method) ?? []), listener]);
  }

  close() {
    this.socket.close();
  }
}

/**
 * Starts a headless browser and connects to its first page. `client` is
 * the page's socket; `close` ends the process and removes its profile.
 */
export async function launchBrowser() {
  const executable = await findChrome();
  const profile = await mkdtemp(path.join(tmpdir(), 'darspack-shots-'));
  const asRoot = typeof process.getuid === 'function' && process.getuid() === 0;
  const child = spawn(
    executable,
    [
      '--headless=new',
      '--remote-debugging-port=0',
      `--user-data-dir=${profile}`,
      '--no-first-run',
      '--no-default-browser-check',
      '--disable-extensions',
      '--disable-background-networking',
      '--disable-component-update',
      '--disable-sync',
      '--disable-breakpad',
      '--force-device-scale-factor=1',
      '--window-size=1280,840',
      // A sandbox needs a user namespace, which a root shell may not have.
      ...(asRoot ? ['--no-sandbox'] : []),
      'about:blank',
    ],
    { stdio: ['ignore', 'ignore', 'pipe'] },
  );
  let stderr = '';
  child.stderr.on('data', (chunk) => {
    stderr = (stderr + chunk).slice(-4000);
  });
  const exited = new Promise((resolve) => child.once('exit', resolve));

  // A browser started on port 0 writes the port it picked into its
  // profile folder.
  const port = await until(
    () => readFile(path.join(profile, 'DevToolsActivePort'), 'utf8')
      .then((text) => Number(text.split('\n')[0]) || undefined, () => undefined),
    { timeoutMs: 20000, what: 'the browser to start' },
  ).catch((error) => {
    child.kill();
    throw new Error(`${error.message}\n${stderr}`);
  });

  const targets = await until(() => fetch(`http://127.0.0.1:${port}/json/list`).then((r) => r.json(), () => undefined), {
    timeoutMs: 10000,
    what: 'the page list',
  });
  const target = targets.find((t) => t.type === 'page');
  if (!target) throw new Error('The browser started without a page.');

  const client = new Client(target.webSocketDebuggerUrl);
  await client.open();

  return {
    client,
    executable,
    async close() {
      await client.send('Browser.close').catch(() => undefined);
      client.close();
      await Promise.race([exited, sleep(3000)]);
      if (child.exitCode === null) child.kill('SIGKILL');
      await rm(profile, { recursive: true, force: true }).catch(() => undefined);
    },
  };
}
