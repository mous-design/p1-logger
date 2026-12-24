import { formatMilli } from "./format";
import type { YDomainOptions } from "./range";

// Shared with ElectricityWidget's compact MiniChart, so the tile and the
// detail view always use the same colors for T1/T2.
export const ELECTRICITY_SERIES = [
  { dataKey: "net_t1_wh", name: "T1", color: "#8884d8" },
  { dataKey: "net_t2_wh", name: "T2", color: "#ff7300" },
] as const;

// "Totaal", not "Gecombineerd", to match the wording already used in
// ElectricityChart's summary line ("Totaal X kWh") -- same word, one less
// thing to reconcile. Exported separately (not just inlined into
// ELECTRICITY_DETAIL_SERIES) so ElectricityWidget's tile can show just this
// one line, matching what the detail view now defaults to.
export const ELECTRICITY_COMBINED_SERIES = [{ dataKey: "combined_wh", name: "Totaal", color: "#82ca9d" }] as const;

// Shared with ElectricityWidget, so tile and detail view scale the same way.
// Net usage per bucket is signed (export below 0), so 0 is the line that
// matters; flatSpan (in Wh) keeps 1-decimal kWh tick labels distinct.
export const ELECTRICITY_Y_DOMAIN: YDomainOptions = { includeZero: true, flatSpan: 1000 };

// One decimal, not two: the same minus-sign-clipping issue the power chart
// hit applies here too (Y_AXIS_WIDTH is shared, and "-1.62 kWh" doesn't fit
// where "-1.6 kWh" does) -- one decimal is still plenty of resolution for
// an axis tick at this scale.
export function formatKwh(wh: number): string {
  return formatMilli(wh, "kWh", 1);
}
