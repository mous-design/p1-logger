import type { Period } from "../types";
import { formatTooltipLabel } from "./ticks";

export interface TooltipOptions {
  /** The points are finer than a day, so above the day view the time goes
   * next to the date (see formatTooltipLabel). */
  withTime: boolean;
  /** For charts with more than one series (T1/T2/total, min/avg/max). */
  showSeriesName: boolean;
}

/** Tooltip props shared by the detail charts: the heading names the
 * quantity, and the time goes in front of each value. A bare time as
 * heading reads as the moment the value belongs to -- misleading for usage,
 * where a point sits at its bucket's start but holds what the register
 * advanced over the whole bucket. */
export function tooltipProps(heading: string, period: Period, format: (value: number) => string, options: TooltipOptions) {
  return {
    labelFormatter: () => heading,
    separator: ": ",
    formatter: (value: unknown, name: unknown, item: { payload?: { t: number } }): [string, string] => {
      const time = formatTooltipLabel(period, item.payload?.t, options.withTime);
      return [typeof value === "number" ? format(value) : String(value), options.showSeriesName ? `${time} ${String(name)}` : time];
    },
  };
}
