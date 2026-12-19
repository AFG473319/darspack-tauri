import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';

// Commands exposed on the backend without a frontend caller.
const BACKEND_ONLY_COMMANDS = new Set(['get_library_path']);

type ParamInfo = { name: string; optional: boolean };

function camelCase(snake: string): string {
  return snake.replace(/_([a-z0-9])/g, (_, c: string) => c.toUpperCase());
}

function registeredCommandNames(libSource: string): string[] {
  const handlers = /generate_handler!\[([\s\S]*?)\]\)/.exec(libSource)?.[1] ?? '';
  return [...handlers.matchAll(/commands::([a-z0-9_]+)/g)].map((m) => m[1]);
}

function parseSignature(commandsSource: string, name: string): ParamInfo[] | null {
  const header = new RegExp(`pub (?:async )?fn ${name}\\s*\\(`).exec(commandsSource);
  if (!header) return null;
  let i = header.index + header[0].length;
  let depth = 1;
  const start = i;
  while (i < commandsSource.length && depth > 0) {
    const ch = commandsSource[i];
    if (ch === '"') {
      i += 1;
      while (i < commandsSource.length && commandsSource[i] !== '"') {
        if (commandsSource[i] === '\\') i += 1;
        i += 1;
      }
    } else if (ch === '(') {
      depth += 1;
    } else if (ch === ')') {
      depth -= 1;
    }
    i += 1;
  }
  const inside = commandsSource.slice(start, i - 1);
  const parts: string[] = [];
  let current = '';
  let nested = 0;
  for (const ch of inside) {
    if ('(<['.includes(ch)) nested += 1;
    if ('>)]'.includes(ch)) nested -= 1;
    if (ch === ',' && nested === 0) {
      parts.push(current);
      current = '';
    } else {
      current += ch;
    }
  }
  if (current.trim()) parts.push(current);
  const params: ParamInfo[] = [];
  for (const part of parts) {
    const [rawName, ...typeParts] = part.split(':');
    const paramName = rawName.trim();
    if (!paramName || paramName === 'app' || paramName === 'state') continue;
    const type = typeParts.join(':').trim();
    params.push({ name: camelCase(paramName), optional: type.startsWith('Option<') });
  }
  return params;
}

function parseFrontendCalls(
  api: string,
  payloadKeys: string[],
): Record<string, string[]> {
  const callPattern = /\binvoke(?:<[^;\n]*?>)?\(\s*['"]([a-z0-9_]+)['"]/g;
  const calls: Record<string, Set<string>> = {};
  let match: RegExpExecArray | null;
  while ((match = callPattern.exec(api))) {
    const name = match[1];
    let i = match.index + match[0].length;
    while (/\s/.test(api[i])) i += 1;
    const keys: string[] = [];
    if (api[i] === ',') {
      i += 1;
      while (/\s/.test(api[i])) i += 1;
      if (api[i] === '{') {
        i += 1;
        let depth = 1;
        let current = '';
        const props: string[] = [];
        while (i < api.length && depth > 0) {
          const ch = api[i];
          if (ch === '"' || ch === "'" || ch === '`') {
            const quote = ch;
            current += ch;
            i += 1;
            while (i < api.length && api[i] !== quote) {
              if (api[i] === '\\') {
                current += api[i];
                i += 1;
                if (i < api.length) current += api[i];
                i += 1;
                continue;
              }
              current += api[i];
              i += 1;
            }
            if (i < api.length) {
              current += api[i];
              i += 1;
            }
            continue;
          }
          if ('{[('.includes(ch)) {
            depth += 1;
            current += ch;
          } else if ('}])'.includes(ch)) {
            if (depth === 1 && ch === '}') {
              if (current.trim()) props.push(current.trim());
              depth = 0;
              i += 1;
              break;
            }
            depth -= 1;
            current += ch;
          } else if (ch === ',' && depth === 1) {
            if (current.trim()) props.push(current.trim());
            current = '';
          } else {
            current += ch;
          }
          i += 1;
        }
        for (const prop of props) {
          const key = prop.split(':')[0].trim();
          if (/^[A-Za-z_$][\w$]*$/.test(key)) keys.push(key);
        }
      } else if (/^payload\b/.test(api.slice(i))) {
        keys.push(...payloadKeys);
      }
    }
    const bucket = calls[name] ?? new Set<string>();
    for (const key of keys) bucket.add(key);
    calls[name] = bucket;
  }
  const out: Record<string, string[]> = {};
  for (const [name, set] of Object.entries(calls)) out[name] = [...set].sort();
  return out;
}

describe('Rust command contract', () => {
  const root = resolve(process.cwd());
  const libSource = readFileSync(resolve(root, 'src-tauri/src/lib.rs'), 'utf8');
  const commandsSource = readFileSync(resolve(root, 'src-tauri/src/commands.rs'), 'utf8');
  const apiSource = readFileSync(resolve(root, 'src/lib/api.ts'), 'utf8');
  const typesSource = readFileSync(resolve(root, 'src/lib/types.ts'), 'utf8');
  const payloadBlock =
    /export type UpdateFileMetaPayload = \{([\s\S]*?)\};/.exec(typesSource)?.[1] ?? '';
  const payloadKeys = [...payloadBlock.matchAll(/^\s*(\w+)\s*:/gm)].map((m) => m[1]);

  const registered = registeredCommandNames(libSource);
  const signatures: Record<string, ParamInfo[]> = {};
  for (const name of registered) {
    const params = parseSignature(commandsSource, name);
    if (params) signatures[name] = params;
  }
  const calls = parseFrontendCalls(apiSource, payloadKeys);

  it('lists every registered command in the frontend contract or allowlist', () => {
    const extra = registered.filter(
      (name) => !(name in calls) && !BACKEND_ONLY_COMMANDS.has(name),
    );
    expect(extra).toEqual([]);
    const missing = Object.keys(calls).filter((name) => !registered.includes(name));
    expect(missing).toEqual([]);
  });

  it('defines a Rust signature for every registered command', () => {
    for (const name of registered) {
      expect(signatures[name], `Rust parameters for ${name}`).toBeDefined();
    }
  });

  it('matches frontend argument names to Rust command parameters', () => {
    for (const [name, sent] of Object.entries(calls)) {
      const params = signatures[name] ?? [];
      const expected = params.map((p) => p.name).sort();
      const required = params
        .filter((p) => !p.optional)
        .map((p) => p.name)
        .sort();
      expect(sent.filter((key) => !expected.includes(key)), `unknown args for ${name}`).toEqual([]);
      for (const key of required) {
        expect(sent, `required argument ${key} for ${name}`).toContain(key);
      }
    }
  });
});
