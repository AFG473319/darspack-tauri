// Desktop colour families (تم‌های رنگی دسکتاپ).
//
// A fresh desktop take on the paper-and-ink system the Android app uses:
// same family idea (classic / pine / plum / honey × dark / light) built
// for larger screens — deeper backgrounds, glassy layered surfaces and
// hairline borders instead of boxes around every row. Every colour the
// UI paints comes from these token objects. Components never hard-code
// hex; App.tsx writes the active tokens onto CSS custom properties, so
// switching family or mode animates through CSS transitions like a
// crossfade.

import type { FileKind } from './lib/types';

export type PaletteMode = 'dark' | 'light';
export type FamilyId = 'classic' | 'pine' | 'plum' | 'honey';

export type ThemeTokens = {
  bg: string;
  surface: string;
  surface2: string;
  surface3: string;
  border: string;
  borderSoft: string;
  text: string;
  muted: string;
  faint: string;
  accent: string;
  accentSoft: string;
  onAccent: string;
  primary: string;
  selection: string;
  danger: string;
  dangerSoft: string;
  success: string;
  successSoft: string;
  warningSoft: string;
};

export type ThemeFamily = {
  labelFa: string;
  labelEn: string;
  swatch: string;
  dark: ThemeTokens;
  light: ThemeTokens;
};

export const FAMILIES: Record<FamilyId, ThemeFamily> = {
  classic: {
    labelFa: 'کلاسیک',
    labelEn: 'Classic',
    swatch: '#e5ac3b',
    dark: {
      bg: '#0b0f1c', surface: '#141b30', surface2: '#1c2742', surface3: '#253352',
      border: '#273354', borderSoft: '#1d2640', text: '#f2ecdc',
      muted: '#a9b0c6', faint: '#727e9c', accent: '#e5ac3b',
      accentSoft: '#33270f', onAccent: '#241703', primary: '#31477c',
      selection: '#26365f', danger: '#e58a84', dangerSoft: '#3a2226',
      success: '#8fd0a0', successSoft: '#17331f',
      warningSoft: 'rgba(229, 172, 59, 0.12)',
    },
    light: {
      bg: '#f5eedf', surface: '#fffdf6', surface2: '#efe4cb', surface3: '#e7d9b8',
      border: '#d9cca6', borderSoft: '#e7dcc0', text: '#1f2a45',
      muted: '#5d6373', faint: '#9a9ca3', accent: '#d99a26',
      accentSoft: '#f5e4b8', onAccent: '#241703', primary: '#31477c',
      selection: '#dde5f5', danger: '#b23a34', dangerSoft: '#f9e8e2',
      success: '#2e7d46', successSoft: '#e2f2e2',
      warningSoft: 'rgba(217, 154, 38, 0.14)',
    },
  },
  pine: {
    labelFa: 'کاجی',
    labelEn: 'Pine',
    swatch: '#67c48a',
    dark: {
      bg: '#0a120e', surface: '#121e17', surface2: '#1a2b20', surface3: '#233a2c',
      border: '#274434', borderSoft: '#1c3327', text: '#ebf3e9',
      muted: '#a3baa8', faint: '#6e8a78', accent: '#67c48a',
      accentSoft: '#173526', onAccent: '#08170e', primary: '#1e5b40',
      selection: '#1f4030', danger: '#e58a84', dangerSoft: '#3a2226',
      success: '#8fd0a0', successSoft: '#17331f',
      warningSoft: 'rgba(103, 196, 138, 0.12)',
    },
    light: {
      bg: '#edf2e9', surface: '#fafcf7', surface2: '#e2eddb', surface3: '#cfdfc4',
      border: '#c4d8bc', borderSoft: '#d8e8cf', text: '#1e3325',
      muted: '#5c7163', faint: '#93a696', accent: '#4fa873',
      accentSoft: '#d8edd9', onAccent: '#0b1f11', primary: '#1f5f43',
      selection: '#d9ebd9', danger: '#b23a34', dangerSoft: '#f9e8e2',
      success: '#2e7d46', successSoft: '#e2f2e2',
      warningSoft: 'rgba(79, 168, 115, 0.14)',
    },
  },
  plum: {
    labelFa: 'آلویی',
    labelEn: 'Plum',
    swatch: '#ee9cbd',
    dark: {
      bg: '#130a12', surface: '#1e1220', surface2: '#2a1a2c', surface3: '#37223a',
      border: '#422a40', borderSoft: '#331f33', text: '#f5eaf0',
      muted: '#c2a3b3', faint: '#8c6f82', accent: '#ee9cbd',
      accentSoft: '#3d1e30', onAccent: '#2b0a18', primary: '#6e2d4a',
      selection: '#40253a', danger: '#e58a84', dangerSoft: '#3a2226',
      success: '#8fd0a0', successSoft: '#17331f',
      warningSoft: 'rgba(238, 156, 189, 0.12)',
    },
    light: {
      bg: '#f8edf1', surface: '#fff9fb', surface2: '#f5e1ea', surface3: '#eccad9',
      border: '#e2bed0', borderSoft: '#eed3de', text: '#3a2230',
      muted: '#7e5e6e', faint: '#ac92a0', accent: '#d96e98',
      accentSoft: '#f9dce9', onAccent: '#300e1c', primary: '#8a3b5c',
      selection: '#f6dee9', danger: '#b23a34', dangerSoft: '#f9e8e2',
      success: '#2e7d46', successSoft: '#e2f2e2',
      warningSoft: 'rgba(217, 110, 152, 0.14)',
    },
  },
  honey: {
    labelFa: 'عسلی',
    labelEn: 'Honey',
    swatch: '#f0c75e',
    dark: {
      bg: '#140f06', surface: '#201808', surface2: '#2c2110', surface3: '#3a2c15',
      border: '#4a391d', borderSoft: '#382b16', text: '#f4ecda',
      muted: '#b9aa87', faint: '#8a7b5d', accent: '#f0c75e',
      accentSoft: '#3d3013', onAccent: '#241703', primary: '#6b4c1e',
      selection: '#3d2c12', danger: '#e58a84', dangerSoft: '#3a2226',
      success: '#8fd0a0', successSoft: '#17331f',
      warningSoft: 'rgba(240, 199, 94, 0.12)',
    },
    light: {
      bg: '#f7f0dc', surface: '#fffbee', surface2: '#f1e4c2', surface3: '#e6d5a3',
      border: '#dfce9f', borderSoft: '#ead9b2', text: '#352b16',
      muted: '#786b4d', faint: '#a39372', accent: '#d9a52c',
      accentSoft: '#f6e8bf', onAccent: '#241703', primary: '#6b4c1e',
      selection: '#f3e5bc', danger: '#b23a34', dangerSoft: '#f9e8e2',
      success: '#2e7d46', successSoft: '#e2f2e2',
      warningSoft: 'rgba(217, 165, 44, 0.14)',
    },
  },
};

export const FAMILY_ORDER: FamilyId[] = ['classic', 'pine', 'plum', 'honey'];

// File-kind badge colours, shared with the sibling apps so a جزوه is the
// same colour everywhere in the family.
export const KIND_COLORS: Record<PaletteMode, Record<FileKind, string>> = {
  dark: {
    'جزوه': '#7cc7ff',
    'نمونه‌سوال': '#f2c14e',
    'کاربرگ': '#8fe3b0',
    'تکلیف': '#c9a7eb',
    'سایر': '#aab2c0',
  },
  light: {
    'جزوه': '#1d6fb8',
    'نمونه‌سوال': '#a8740a',
    'کاربرگ': '#1e8a4c',
    'تکلیف': '#7c4dbd',
    'سایر': '#5b6472',
  },
};

export const KINDS: FileKind[] = ['جزوه', 'نمونه‌سوال', 'کاربرگ', 'تکلیف', 'سایر'];

/** The token object for one family + mode ('dark' | 'light'). */
export function tokensFor(family: FamilyId, mode: PaletteMode): ThemeTokens {
  const fam: ThemeFamily = FAMILIES[family] ?? FAMILIES.classic;
  return mode === 'light' ? fam.light : fam.dark;
}
