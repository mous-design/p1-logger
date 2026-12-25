import meter from "./meter.json" with { type: "json" };

// All times are shown in the meter's time zone, wherever the dashboard is
// viewed (docs/adr/0003). A plain Date uses the viewer's own zone, so the
// linter allows Date and Intl only in this file and in tests.

export function nowSeconds(): number {
  return Math.floor(Date.now() / 1000);
}

/** `options` picks the parts to show, such as the weekday or the hour. */
export function formatLocal(t: number, options: Intl.DateTimeFormatOptions): string {
  return new Date(t * 1000).toLocaleString("nl-NL", { ...options, timeZone: meter.timeZone });
}

/** Time of day, such as "14:05". */
export function formatTime(t: number): string {
  return formatLocal(t, { hour: "2-digit", minute: "2-digit" });
}

// Sweden writes its dates as YYYY-MM-DD. One shared formatter, because
// creating one is slow and a long period asks for the day of every bucket.
const ISO_DAY = new Intl.DateTimeFormat("sv-SE", { timeZone: meter.timeZone });

/** The calendar day of `t` at the meter, as "YYYY-MM-DD" -- the same form as
 * a tariff period's from/until, so plain string comparison orders them
 * correctly. */
export function localDay(t: number): string {
  return ISO_DAY.format(t * 1000);
}
