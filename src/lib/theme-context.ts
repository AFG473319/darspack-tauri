// Active theme handed down the tree: colour tokens, the resolved mode
// ('dark' | 'light', after folding 'system') and per-kind badge colours.
import { createContext, useContext } from 'react';
import { KIND_COLORS, tokensFor } from '../theme';
import type { PaletteMode, ThemeTokens } from '../theme';
import type { FileKind } from './types';

export type ThemeContextValue = {
  tokens: ThemeTokens;
  mode: PaletteMode;
  kindColors: Record<FileKind, string>;
};

export const ThemeContext = createContext<ThemeContextValue>({
  tokens: tokensFor('classic', 'dark'),
  mode: 'dark',
  kindColors: KIND_COLORS.dark,
});

export function useTheme(): ThemeContextValue {
  return useContext(ThemeContext);
}
