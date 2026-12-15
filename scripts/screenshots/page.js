// The driver: one page of the built app, driven the way a user drives it
// (real mouse and keyboard events through the DevTools Protocol) and
// captured as a PNG.
//
// A target is a CSS selector, or `{ css, text | has, index }`: `text`
// matches an element's whole text, `has` a part of it, `index` picks one
// of several matches.

import { mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { sleep, until } from './cdp.js';

const READY_DEFAULT = '.file-row, .empty-state, .error-card';

const VIRTUAL_KEYS = {
  ArrowDown: 40,
  ArrowLeft: 37,
  ArrowRight: 39,
  ArrowUp: 38,
  Backspace: 8,
  Delete: 46,
  End: 35,
  Enter: 13,
  Escape: 27,
  F1: 112,
  F5: 116,
  Home: 36,
  Tab: 9,
};

// Hidden for every capture unless a scenario wants to show it: the
// banner that marks the browser preview (the installed app has none),
// and the blinking text caret, which would make captures differ by
// timing.
const SHOT_STYLE = '.preview-banner { display: none !important; } * { caret-color: transparent !important; }';

export class Page {
  constructor(client) {
    this.client = client;
    this.errors = [];
    this.warnings = [];
    this.notes = [];
    this.size = { width: 1280, height: 840 };
    this.prefsScript = undefined;
    client.on('Runtime.exceptionThrown', ({ exceptionDetails }) => {
      this.errors.push(exceptionDetails.exception?.description ?? exceptionDetails.text);
    });
    client.on('Log.entryAdded', ({ entry }) => {
      const text = entry.url ? `${entry.text} (${entry.url})` : entry.text;
      if (entry.level === 'error') this.errors.push(text);
      else if (entry.level === 'warning') this.warnings.push(text);
    });
    client.on('Runtime.consoleAPICalled', ({ type, args }) => {
      const text = args.map((arg) => arg.value ?? arg.description ?? '').join(' ');
      if (type === 'error') this.errors.push(text);
      else if (type === 'warning') this.warnings.push(text);
    });
  }

  async start() {
    await this.client.send('Page.enable');
    await this.client.send('Runtime.enable');
    await this.client.send('Log.enable');
    // "Copy" buttons should be able to say that they copied.
    await this.client
      .send('Browser.grantPermissions', { permissions: ['clipboardReadWrite', 'clipboardSanitizedWrite'] })
      .catch(() => this.notes.push('clipboard permission not granted'));
  }

  /** Runs a script in the page and returns its value as JSON. */
  async evaluate(expression) {
    const reply = await this.client.send('Runtime.evaluate', {
      expression,
      returnByValue: true,
      awaitPromise: true,
    });
    if (reply.exceptionDetails) {
      const details = reply.exceptionDetails;
      throw new Error(`Page script failed: ${details.exception?.description ?? details.text}\n  ${expression.slice(0, 300)}`);
    }
    return reply.result.value;
  }

  exists(selector) {
    return this.evaluate(`Boolean(document.querySelector(${JSON.stringify(selector)}))`);
  }

  /** The viewport, the system preferences the page may ask for. */
  async setSize({ width, height, colorScheme = 'light' }) {
    this.size = { width, height };
    await this.client.send('Emulation.setDeviceMetricsOverride', {
      width,
      height,
      deviceScaleFactor: 1,
      mobile: false,
    });
    // Reduced motion makes every state appear at once, so a capture
    // never depends on how far an animation had got.
    await this.client.send('Emulation.setEmulatedMedia', {
      media: 'screen',
      features: [
        { name: 'prefers-reduced-motion', value: 'reduce' },
        { name: 'prefers-color-scheme', value: colorScheme },
      ],
    });
  }

  /** The app reads its interface preferences from localStorage on start. */
  async setPreferences(prefs = {}) {
    const stored = {
      'dp-lang': prefs.lang,
      'dp-family': prefs.family,
      'dp-mode': prefs.mode,
      'dp-font-size': prefs.fontSize,
    };
    const source = `try { ${Object.entries(stored)
      .filter(([, value]) => value !== undefined)
      .map(([key, value]) => `localStorage.setItem(${JSON.stringify(key)}, ${JSON.stringify(String(value))});`)
      .join(' ')} } catch (error) {}`;
    if (this.prefsScript) {
      await this.client
        .send('Page.removeScriptToEvaluateOnNewDocument', { identifier: this.prefsScript })
        .catch(() => undefined);
    }
    ({ identifier: this.prefsScript } = await this.client.send('Page.addScriptToEvaluateOnNewDocument', { source }));
  }

  /** Loads the page and waits until it has loaded. */
  async open(url) {
    this.errors.length = 0;
    this.warnings.length = 0;
    await this.client.send('Page.navigate', { url });
    await until(() => this.evaluate('document.readyState').then((state) => (state === 'complete' ? true : undefined), () => undefined), {
      timeoutMs: 20000,
      what: 'the page to load',
    });
  }

  async waitFor(selector, { gone = false, timeoutMs = 4000 } = {}) {
    await until(() => this.exists(selector).then((found) => (found !== gone ? true : undefined), () => undefined), {
      timeoutMs,
      what: gone ? `${selector} to disappear` : `${selector}`,
    }).catch(async (error) => {
      throw await this.describe(error.message, selector);
    });
  }

  /** An error that says what the page showed instead. */
  async describe(problem, wanted) {
    return Object.assign(new Error(problem), { wanted, page: await this.snapshot() });
  }

  async snapshot() {
    const facts = await this.evaluate(`(() => {
      const text = (el) => (el ? el.textContent.replace(/\\s+/g, ' ').trim().slice(0, 200) : null);
      return {
        path: location.pathname + location.search,
        title: document.title,
        errorCard: text(document.querySelector('.error-card')),
        fileRows: document.querySelectorAll('.file-row').length,
        modal: text(document.querySelector('.modal-title')),
        toasts: [...document.querySelectorAll('.toast')].map(text),
      };
    })()`).catch((error) => ({ unavailable: error.message }));
    return { ...facts, console: this.errors.slice(0, 5) };
  }

  /** The centre of the first element a target matches, in page pixels. */
  async locate(target) {
    const spec = typeof target === 'string' ? { css: target } : target;
    const what = [spec.css, spec.text !== undefined ? `with text ${JSON.stringify([].concat(spec.text))}` : '', spec.has !== undefined ? `containing ${JSON.stringify([].concat(spec.has))}` : '', spec.index != null ? `number ${spec.index}` : ''].filter(Boolean).join(' ');
    // A step often aims at a screen that is still mounting after the
    // previous click (a view transition, a lazy list), so wait for the
    // element to appear instead of failing on the first look. It must
    // also hold still between two looks: an entrance animation moves
    // the element, and a click aimed at where it was lands beside it.
    let missing = null;
    let last = null;
    const found = await until(
      () =>
        this.evaluate(`(() => {
      const spec = ${JSON.stringify(spec)};
      const squash = (s) => (s ?? '').replace(/\\s+/g, ' ').trim();
      const shown = (el) => {
        const r = el.getBoundingClientRect();
        const s = getComputedStyle(el);
        return r.width > 0 && r.height > 0 && s.visibility !== 'hidden' && s.display !== 'none';
      };
      let nodes = [...document.querySelectorAll(spec.css)].filter(shown);
      if (spec.text !== undefined) {
        const whole = [].concat(spec.text).map(squash);
        nodes = nodes.filter((n) => whole.includes(squash(n.textContent)));
      }
      if (spec.has !== undefined) {
        const parts = [].concat(spec.has).map(squash);
        nodes = nodes.filter((n) => parts.some((part) => squash(n.textContent).includes(part)));
      }
      const el = nodes[spec.index ?? 0];
      if (!el) return { missing: true, matching: document.querySelectorAll(spec.css).length, shown: nodes.length };
      el.scrollIntoView({ block: 'nearest', inline: 'nearest', behavior: 'instant' });
      const r = el.getBoundingClientRect();
      return { x: r.left + r.width / 2, y: r.top + r.height / 2 };
    })()`).catch(() => undefined).then((result) => {
          if (!result || result.missing) {
            if (result) missing = result;
            last = null;
            return undefined;
          }
          if (last && Math.abs(result.x - last.x) <= 2 && Math.abs(result.y - last.y) <= 2) return result;
          last = result;
          return undefined;
        }),
      { timeoutMs: 4000, everyMs: 75, what: `${what} to appear` },
    ).catch(() => undefined);
    if (!found) {
      throw await this.describe(`No element matches ${what}: ${missing?.shown ?? 0} of ${missing?.matching ?? 0} are shown.`, what);
    }
    return found;
  }

  async moveTo(point) {
    await this.client.send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: point.x, y: point.y });
  }

  /** Hovers an element: its hover style, and anything shown on hover. */
  async hover(target) {
    await this.moveTo(await this.locate(target));
    await sleep(250);
  }

  /** Moves the pointer onto the title bar, where nothing reacts to it. */
  async leave() {
    await this.moveTo({ x: Math.floor(this.size.width / 2), y: 8 });
    await sleep(250);
  }

  async click(target, { button = 'left', count = 1 } = {}) {
    const point = await this.locate(target);
    const held = button === 'right' ? 2 : 1;
    await this.moveTo(point);
    for (let n = 1; n <= count; n += 1) {
      await this.client.send('Input.dispatchMouseEvent', { type: 'mousePressed', ...point, button, buttons: held, clickCount: n });
      await this.client.send('Input.dispatchMouseEvent', { type: 'mouseReleased', ...point, button, buttons: 0, clickCount: n });
      await sleep(25);
    }
    await sleep(150);
  }

  async rightClick(target) {
    const point = await this.locate(target);
    await this.moveTo(point);
    await this.client.send('Input.dispatchMouseEvent', { type: 'mousePressed', ...point, button: 'right', buttons: 2, clickCount: 1 });
    await this.client.send('Input.dispatchMouseEvent', { type: 'mouseReleased', ...point, button: 'right', buttons: 0, clickCount: 1 });
    await sleep(200);
    if (await this.exists('.ctx-menu')) return;
    // Platforms disagree on whether the press or the release raises
    // `contextmenu`; raise it the way the page listens for it.
    await this.evaluate(`(() => {
      const el = document.elementFromPoint(${point.x}, ${point.y});
      el?.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: ${point.x}, clientY: ${point.y}, button: 2 }));
    })()`);
    await sleep(200);
  }

  /** Types into the focused element, as a keyboard does. */
  async type(text) {
    await this.client.send('Input.insertText', { text });
    await sleep(200);
  }

  /** One key, with optional modifiers (1 shift, 2 control, 4 alt, 8 meta). */
  async press(key, modifiers = 0) {
    const code = key === ' ' ? 'Space' : key.length === 1 ? `Key${key.toUpperCase()}` : key;
    const keyCode = VIRTUAL_KEYS[key] ?? key.toUpperCase().charCodeAt(0);
    const event = { key, code, modifiers, windowsVirtualKeyCode: keyCode, nativeVirtualKeyCode: keyCode };
    const printable = key.length === 1 && modifiers === 0;
    await this.client.send('Input.dispatchKeyEvent', { type: printable ? 'keyDown' : 'rawKeyDown', ...event, ...(printable ? { text: key } : {}) });
    await this.client.send('Input.dispatchKeyEvent', { type: 'keyUp', ...event });
    await sleep(150);
  }

  async scroll(deltaY, over) {
    const point = over ? await this.locate(over) : { x: Math.floor(this.size.width / 2), y: Math.floor(this.size.height / 2) };
    await this.client.send('Input.dispatchMouseEvent', { type: 'mouseWheel', ...point, deltaX: 0, deltaY });
    await sleep(300);
  }

  /** Sets a form control's value the way a change from the page itself would. */
  async setValue(target, value) {
    const spec = typeof target === 'string' ? { css: target } : target;
    // A control can mount a moment after the click that opens its pane.
    await this.locate(target);
    await this.evaluate(`(() => {
      const el = document.querySelectorAll(${JSON.stringify(spec.css)})[${spec.index ?? 0}];
      if (!el) throw new Error('no element matches ${JSON.stringify(spec)}');
      const proto = el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
      Object.getOwnPropertyDescriptor(proto, 'value').set.call(el, ${JSON.stringify(value)});
      el.dispatchEvent(new Event('input', { bubbles: true }));
      el.dispatchEvent(new Event('change', { bubbles: true }));
    })()`);
    await sleep(150);
  }

  /** Makes the page believe files are being dragged over `target`. */
  async dragOver(target) {
    const point = await this.locate(target);
    const data = { items: [], files: [], dragOperationsMask: 1 };
    for (const type of ['dragEnter', 'dragOver', 'dragOver']) {
      await this.client.send('Input.dispatchDragEvent', { type, ...point, data }).catch((error) => {
        this.notes.push(`Input.dispatchDragEvent ${type}: ${error.message}`);
      });
    }
    await sleep(250);
    if (await this.exists('.drop-overlay')) return;
    await this.evaluate(`(() => {
      const el = document.querySelector('.library-wrap');
      const init = { bubbles: true, cancelable: true, clientX: ${point.x}, clientY: ${point.y} };
      const dataTransfer = new DataTransfer();
      for (const type of ['dragenter', 'dragover']) el.dispatchEvent(new DragEvent(type, { ...init, dataTransfer }));
    })()`);
    await sleep(300);
  }

  /** Ends a drag without dropping, as moving the pointer off the window does. */
  async dragLeave() {
    await this.client.send('Input.dispatchDragEvent', { type: 'dragCancel', x: 0, y: 0, data: { items: [], files: [], dragOperationsMask: 1 } }).catch(() => undefined);
    await this.evaluate(`document.querySelector('.library-wrap')?.dispatchEvent(new DragEvent('dragleave', { bubbles: true, cancelable: true }))`);
    await sleep(300);
  }

  /** Drops `this.sampleFiles` on `target`. */
  async drop(target) {
    const point = await this.locate(target);
    const files = this.sampleFiles ?? [];
    const names = files.map((file) => file.split(/[\\/]/).pop());
    // A probe records whether a drop event reaches the page, so the
    // synthetic fallback below runs only when the real one did nothing
    // (a lone drop command, with no drag session before it, is ignored).
    await this.evaluate(`(() => {
      window.__shotDrop = false;
      document.addEventListener('drop', () => { window.__shotDrop = true; }, { once: true, capture: true });
    })()`).catch(() => undefined);
    const data = { items: [], files, dragOperationsMask: 1 };
    for (const type of ['dragEnter', 'dragOver', 'drop']) {
      await this.client.send('Input.dispatchDragEvent', { type, ...point, data }).catch((error) => {
        this.notes.push(`Input.dispatchDragEvent ${type}: ${error.message}`);
      });
    }
    await sleep(300);
    const seen = await this.evaluate('window.__shotDrop === true').catch(() => false);
    if (!seen) {
      await this.evaluate(`(() => {
        const el = document.querySelector('.library-wrap');
        const dataTransfer = new DataTransfer();
        for (const name of ${JSON.stringify(names)}) {
          dataTransfer.items.add(new File(['sample'], name));
        }
        el.dispatchEvent(new DragEvent('drop', { bubbles: true, cancelable: true, clientX: ${point.x}, clientY: ${point.y}, dataTransfer }));
      })()`);
      await sleep(300);
    }
  }

  async hideExtras({ keepBanner = false }) {
    await this.evaluate(`(() => {
      let style = document.getElementById('shot-style');
      if (!style) { style = document.createElement('style'); style.id = 'shot-style'; document.head.append(style); }
      style.textContent = ${JSON.stringify(keepBanner ? '* { caret-color: transparent !important; }' : SHOT_STYLE)};
    })()`);
  }

  async screenshot(file) {
    await this.evaluate('document.fonts.ready.then(() => true)');
    await this.evaluate('new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(() => done(true))))');
    const { data } = await this.client.send('Page.captureScreenshot', { format: 'png' });
    await mkdir(path.dirname(file), { recursive: true });
    await writeFile(file, Buffer.from(data, 'base64'));
  }

  /** Performs one step of a scenario. The step's first key names it. */
  async step(step) {
    const [name, value] = Object.entries(step)[0];
    switch (name) {
      case 'click':
        await this.click(value, { button: step.button, count: step.count });
        break;
      case 'rightClick':
        await this.rightClick(value);
        break;
      case 'hover':
        await this.hover(value);
        break;
      case 'leave':
        await this.leave();
        break;
      case 'type':
        await this.type(value);
        break;
      case 'press':
        await this.press(value, step.modifiers ?? 0);
        break;
      case 'scroll':
        await this.scroll(value, step.over);
        break;
      case 'set':
        await this.setValue(value, step.value);
        break;
      case 'dragOver':
        await this.dragOver(value);
        break;
      case 'dragLeave':
        await this.dragLeave();
        break;
      case 'drop':
        await this.drop(value);
        break;
      case 'wait':
        await this.waitFor(value, { gone: step.gone, timeoutMs: step.timeoutMs });
        break;
      case 'sleep':
        await sleep(value);
        break;
      default:
        throw new Error(`Unknown step "${name}".`);
    }
  }
}

export { READY_DEFAULT };
