// What is varied around a scenario: the colour family with the light or
// dark mode, the interface language, and the window size.
//
// The colour families are read from the app's own list, so a new family
// is captured without touching this file.

import { readFile } from 'node:fs/promises';

/** The window the app opens with; the other sizes are the extremes. */
export const DEFAULT_SIZE = { name: '1280x840', width: 1280, height: 840 };
export const OTHER_SIZES = [
  { name: '940x620', width: 940, height: 620 },
  { name: '1920x1080', width: 1920, height: 1080 },
];

export async function readFamilies(themeFile) {
  const source = await readFile(themeFile, 'utf8');
  const list = /FAMILY_ORDER[^=]*=\s*\[([^\]]*)\]/.exec(source);
  if (!list) throw new Error(`No FAMILY_ORDER list found in ${themeFile}`);
  const families = [...list[1].matchAll(/'([^']+)'/g)].map((match) => match[1]);
  if (!families.length) throw new Error(`FAMILY_ORDER in ${themeFile} lists no family`);
  return families;
}

/**
 * Every capture taken of a scenario. A scenario says how far to go:
 *   `themes: 'all'`  each colour family, in both modes
 *   otherwise        the first family in both modes
 *   `captures: 'one'` one capture, the first family in the dark mode
 *   `sizes: true`    also the other window sizes
 * Every scenario is also taken in English, where the layout mirrors.
 * `variant` carries interface preferences of a scenario.
 */
export function variantsFor(scenario, families) {
  const captures = [];
  const themes = scenario.themes === 'all' ? families : [families[0]];
  const modes = scenario.captures === 'one' ? ['dark'] : ['dark', 'light'];
  for (const family of themes) {
    for (const mode of modes) {
      captures.push({ family, mode, colorScheme: mode, lang: 'fa', size: DEFAULT_SIZE });
    }
  }
  if (scenario.captures !== 'one' && scenario.languages !== 'fa') {
    captures.push({ family: families[0], mode: 'dark', colorScheme: 'dark', lang: 'en', size: DEFAULT_SIZE });
  }
  if (scenario.sizes) {
    for (const size of OTHER_SIZES) {
      captures.push({ family: families[0], mode: 'dark', colorScheme: 'dark', lang: 'fa', size });
    }
  }
  const seen = new Set();
  return captures.flatMap((capture) => {
    const merged = { ...capture, ...scenario.variant };
    const id = `${merged.lang}/${merged.family}-${merged.mode}/${merged.size.name}`;
    if (seen.has(id)) return [];
    seen.add(id);
    return [{ ...merged, id }];
  });
}
