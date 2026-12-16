// Controlled dropdown display value: the label of the option the
// current value selects. When the value matches no option (the option
// list changed under it), the value itself is shown instead of the
// first option, so the control never claims a selection that the
// applied filter state does not have.

export type DropdownOption = { value: string; label: string };

export function optionLabelForValue(
  options: readonly DropdownOption[],
  value: string,
): string {
  return options.find((o) => o.value === value)?.label ?? value;
}
