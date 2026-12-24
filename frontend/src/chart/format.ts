export type MilliUnit = "kW" | "kWh" | "m³";

/** Every value arrives as a milli-unit integer (W, Wh, dm³ -- the int-only
 * parse path, see docs/adr/0003); this is the one place that turns one into its
 * display unit. Precision is a per-context choice (axis tick vs tooltip vs
 * headline number vs live reading), so callers pass it explicitly instead
 * of each redefining its own near-identical formatter. The space is a
 * non-breaking one: Recharts would otherwise wrap a longer axis label like
 * "-0.1 kWh" onto two lines. */
export function formatMilli(value: number, unit: MilliUnit, decimals: number): string {
  return `${(value / 1000).toFixed(decimals)}\u00a0${unit}`;
}

/** "0.20€" -- the euro sign after the amount, matching the summary lines it's
 * used in. Rounds a tiny negative to "0.00€" instead of "-0.00€". */
export function formatEuro(eur: number): string {
  return `${(Math.abs(eur) < 0.005 ? 0 : eur).toFixed(2)}€`;
}
