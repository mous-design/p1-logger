import { formatMilli } from "./format";
import type { YDomainOptions } from "./range";

// Shared with PowerWidget's compact MiniChart, so the tile and the detail
// view always use the same colors for min/avg/max.
export const POWER_SERIES = [
  { dataKey: "min_w", name: "min", color: "#8884d8" },
  { dataKey: "avg_w", name: "avg", color: "#82ca9d" },
  { dataKey: "max_w", name: "max", color: "#ff7300" },
] as const;

// Shared with PowerWidget, so tile and detail view scale the same way. 0 is
// the import/export boundary; flatSpan (in W) keeps 1-decimal kW tick
// labels distinct on a flat line.
export const POWER_Y_DOMAIN: YDomainOptions = { includeZero: true, flatSpan: 1000 };

// kW, not W: household power here is a handful of kW, so "-3000 W" is both
// harder to read at a glance and long enough to get clipped against the
// chart's left edge (the minus sign was falling outside the axis's
// auto-computed width) -- "-3.0 kW" is shorter and reads better.
export function formatKw(watts: number): string {
  return formatMilli(watts, "kW", 1);
}
