import { formatMilli } from "./format";
import type { YDomainOptions } from "./range";

// Shared with GasWidget's compact MiniChart and the Tellerstanden tile, so
// gas always reads in the same color. Not a CSS token like --import/--export:
// it's passed as a Recharts stroke, an SVG attribute where var() isn't
// reliably resolved.
export const GAS_COLOR = "#8884d8";
export const GAS_SERIES = [{ dataKey: "import_dm3", name: "verbruik", color: GAS_COLOR }] as const;

// Shared with GasWidget, so tile and detail view scale the same way. Gas
// usage is never negative, so includeZero makes 0 the axis floor -- also on
// a day without any gas use, where flatSpan (in dm3) keeps the 2-decimal m3
// tick labels distinct instead of a sliver around 0.
export const GAS_Y_DOMAIN: YDomainOptions = { includeZero: true, flatSpan: 100 };

// dm3 -> m3: matches the unit gasmeters and bills are normally read in.
export function formatM3(dm3: number): string {
  return formatMilli(dm3, "m³", 2);
}
