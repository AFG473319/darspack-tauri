// Chapter/lesson number parsing for metadata forms.
//
// Empty text means "no value" (null). Any other text must be a whole
// string of digits forming a positive safe integer; decimals, signs,
// embedded or trailing characters, zero, and values past the safe
// integer range are reported invalid instead of being truncated.
import { latinDigits } from './normalize';

export type PositiveIntParseResult =
  | { ok: true; value: number | null }
  | { ok: false };

export function parsePositiveIntField(text: string): PositiveIntParseResult {
  const digits = latinDigits(text).trim();
  if (!digits) return { ok: true, value: null };
  if (!/^\d+$/.test(digits)) return { ok: false };
  const value = Number(digits);
  if (!Number.isSafeInteger(value) || value <= 0) return { ok: false };
  return { ok: true, value };
}
