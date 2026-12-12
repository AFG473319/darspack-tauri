// Active theme handed down the tree: colour tokens, the resolved mode
// ('dark' | 'light', after folding 'system') and per-kind badge colours.
import { createContext, useContext } from 'react';

export const ThemeContext = createContext({
  tokens: {},
  mode: 'dark',
  kindColors: {},
});

export function useTheme() {
  return useContext(ThemeContext);
}
