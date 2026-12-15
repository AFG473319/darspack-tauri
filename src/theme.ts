// Desktop colour families (تم‌های رنگی دسکتاپ).
//
// Paper-and-ink families built around the app icon: a deep navy desk,
// warm cream paper and one saffron bookmark in classic, with three
// kindred palettes (pine, plum, honey) that keep the same contrast
// contract. Every colour the UI paints comes from these token objects;
// components never hard-code hex. App.tsx writes the active tokens onto
// CSS custom properties, so switching family or mode crossfades.
//
// Two accent tokens keep text readable in every family:
//   accent     — fills (primary button, focus ring, selection marks)
//   accentInk  — accent-coloured text and icons on paper surfaces
// Light palettes darken accentInk (and give accent a dark onAccent ink
// or a deep fill) so every text pair clears WCAG AA.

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
  accentInk: string;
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
    swatch: '#e2a93b',
    dark: {
      bg: '#0d111b', surface: '#141a27', surface2: '#1b2333', surface3: '#243047',
      border: '#2a3650', borderSoft: '#1d2639', text: '#f1ebdb',
      muted: '#a3acc0', faint: '#76829e', accent: '#e2a93b',
      accentInk: '#e2a93b', accentSoft: '#2f2612', onAccent: '#211603',
      primary: '#3a5286', selection: '#24355c', danger: '#e6857f',
      dangerSoft: '#3a2125', success: '#82c99a', successSoft: '#16301f',
      warningSoft: 'rgba(226, 169, 59, 0.10)',
    },
    light: {
      bg: '#f2ebdc', surface: '#fbf8f0', surface2: '#efe6d3', surface3: '#e4d7bb',
      border: '#d5c6a3', borderSoft: '#e6dbc3', text: '#1d2437',
      muted: '#575e70', faint: '#6f7483', accent: '#cf8f1f',
      accentInk: '#8a5a0b', accentSoft: '#f3e3b9', onAccent: '#221703',
      primary: '#31477c', selection: '#dbe3f3', danger: '#b03a34',
      dangerSoft: '#f8e6e1', success: '#2c7443', successSoft: '#e0f0e1',
      warningSoft: 'rgba(207, 143, 31, 0.12)',
    },
  },
  pine: {
    labelFa: 'کاجی',
    labelEn: 'Pine',
    swatch: '#69bd88',
    dark: {
      bg: '#0b1310', surface: '#111d17', surface2: '#17281f', surface3: '#1f362a',
      border: '#274535', borderSoft: '#1b3125', text: '#e9f2e7',
      muted: '#9cb4a5', faint: '#708b7b', accent: '#69bd88',
      accentInk: '#69bd88', accentSoft: '#12301f', onAccent: '#06180c',
      primary: '#1f5a40', selection: '#1c3a2b', danger: '#e6857f',
      dangerSoft: '#3a2125', success: '#82c99a', successSoft: '#16301f',
      warningSoft: 'rgba(105, 189, 136, 0.10)',
    },
    light: {
      bg: '#eef2e7', surface: '#f9fbf5', surface2: '#e4ecdc', surface3: '#d5e1c9',
      border: '#c2d4b8', borderSoft: '#d6e3cc', text: '#1a2c20',
      muted: '#52685a', faint: '#6a8075', accent: '#2f7d55',
      accentInk: '#266a47', accentSoft: '#d6ebd9', onAccent: '#f7fbf6',
      primary: '#1f5f43', selection: '#d6e8d7', danger: '#a83a34',
      dangerSoft: '#f8e6e1', success: '#2c7443', successSoft: '#e0f0e1',
      warningSoft: 'rgba(47, 125, 85, 0.10)',
    },
  },
  plum: {
    labelFa: 'آلویی',
    labelEn: 'Plum',
    swatch: '#e595b7',
    dark: {
      bg: '#150d14', surface: '#1f141f', surface2: '#2a1c2b', surface3: '#372537',
      border: '#462f44', borderSoft: '#352334', text: '#f4e9f0',
      muted: '#bfa2b3', faint: '#8f7285', accent: '#e595b7',
      accentInk: '#e595b7', accentSoft: '#3a1d2e', onAccent: '#2a0917',
      primary: '#6b2d4a', selection: '#3d2439', danger: '#e6857f',
      dangerSoft: '#3a2125', success: '#82c99a', successSoft: '#16301f',
      warningSoft: 'rgba(229, 149, 183, 0.10)',
    },
    light: {
      bg: '#f7edf1', surface: '#fdf8fa', surface2: '#f3e0e9', surface3: '#e9ccd9',
      border: '#dfbfd0', borderSoft: '#ecd3de', text: '#33202c',
      muted: '#735667', faint: '#8a7080', accent: '#a8406c',
      accentInk: '#953a61', accentSoft: '#f6dbe8', onAccent: '#fff8fb',
      primary: '#86395b', selection: '#f2dbe6', danger: '#a83a34',
      dangerSoft: '#f8e6e1', success: '#2c7443', successSoft: '#e0f0e1',
      warningSoft: 'rgba(168, 64, 108, 0.10)',
    },
  },
  honey: {
    labelFa: 'عسلی',
    labelEn: 'Honey',
    swatch: '#ecc050',
    dark: {
      bg: '#151006', surface: '#1f180a', surface2: '#2b2111', surface3: '#382b16',
      border: '#4a391d', borderSoft: '#372a15', text: '#f3ebd9',
      muted: '#b6a785', faint: '#8c7e60', accent: '#ecc050',
      accentInk: '#ecc050', accentSoft: '#3a2d12', onAccent: '#241703',
      primary: '#6a4c1f', selection: '#3a2b12', danger: '#e6857f',
      dangerSoft: '#3a2125', success: '#82c99a', successSoft: '#16301f',
      warningSoft: 'rgba(236, 192, 80, 0.10)',
    },
    light: {
      bg: '#f6efdb', surface: '#fdf9ee', surface2: '#f1e4c4', surface3: '#e6d5a5',
      border: '#dccb9c', borderSoft: '#e9d9b3', text: '#2f2714',
      muted: '#6d6148', faint: '#857759', accent: '#c98d1c',
      accentInk: '#845808', accentSoft: '#f4e5bc', onAccent: '#241703',
      primary: '#6a4c1f', selection: '#f2e3ba', danger: '#a83a34',
      dangerSoft: '#f8e6e1', success: '#2c7443', successSoft: '#e0f0e1',
      warningSoft: 'rgba(201, 141, 28, 0.12)',
    },
  },
};

export const FAMILY_ORDER: FamilyId[] = ['classic', 'pine', 'plum', 'honey'];

// File-kind colours, shared with the sibling apps so a جزوه is the
// same colour everywhere in the family. Used for small glyphs and dots
// on paper surfaces, so each clears AA against both surface tones.
export const KIND_COLORS: Record<PaletteMode, Record<FileKind, string>> = {
  dark: {
    'جزوه': '#79b6ee',
    'نمونه‌سوال': '#e3b04b',
    'کاربرگ': '#7bc99b',
    'تکلیف': '#b597e0',
    'سایر': '#9aa4b5',
  },
  light: {
    'جزوه': '#1e64a5',
    'نمونه‌سوال': '#855606',
    'کاربرگ': '#1d7747',
    'تکلیف': '#6b45a8',
    'سایر': '#556070',
  },
};

export const KINDS: FileKind[] = ['جزوه', 'نمونه‌سوال', 'کاربرگ', 'تکلیف', 'سایر'];

/** The token object for one family + mode ('dark' | 'light'). */
export function tokensFor(family: FamilyId, mode: PaletteMode): ThemeTokens {
  const fam: ThemeFamily = FAMILIES[family] ?? FAMILIES.classic;
  return mode === 'light' ? fam.light : fam.dark;
}
