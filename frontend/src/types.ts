/** In the order in which the period menu lists them. */
export const PERIODS = ["day", "week", "month", "year", "5year"] as const;
export type Period = (typeof PERIODS)[number];

export type Metric = "power" | "electricity" | "gas";

/** A dashboard tile: one per metric, plus the live "Tellerstanden" overview. */
export type WidgetId = "overview" | Metric;

export interface Widget {
  id: WidgetId;
  label: string;
}

export interface PowerPoint {
  t: number;
  min_w: number;
  avg_w: number;
  max_w: number;
}

/** Where a period starts and ends, and where to go from there. */
export interface PeriodBounds {
  start: number;
  /** Exclusive. */
  end: number;
  /** An anchor in the period before this one. */
  previous: number;
  /** An anchor in the period after this one; null if that hasn't started yet. */
  next: number | null;
}

export interface PowerSeries extends PeriodBounds {
  metric: "power";
  period: Period;
  points: PowerPoint[];
}

export interface ElectricityPoint {
  t: number;
  /** Raw register readings at the end of the bucket. */
  import_t1_wh: number;
  export_t1_wh: number;
  import_t2_wh: number;
  export_t2_wh: number;
}

export interface ElectricitySeries extends PeriodBounds {
  metric: "electricity";
  period: Period;
  /** The register at `start` (the last bucket before it); absent if nothing
   * was recorded before `start` -- see usage.ts for why this isn't just
   * points[0]. */
  baseline?: ElectricityPoint;
  points: ElectricityPoint[];
}

export interface GasPoint {
  t: number;
  import_dm3: number;
}

export interface GasSeries extends PeriodBounds {
  metric: "gas";
  period: Period;
  /** Same as ElectricitySeries.baseline. */
  baseline?: GasPoint;
  points: GasPoint[];
}

export type Series = PowerSeries | ElectricitySeries | GasSeries;

/** Live snapshot from `/api/current` -- read straight from today's raw
 * day-file, not the aggregates. `power_w` is netted (import minus export);
 * everything else is the raw register value exactly as it'd read on the
 * physical meter -- the "Tellerstanden" widget shows literal tellerstanden,
 * not a computed net. Every field is independently nullable: no data yet
 * (just after a UTC-midnight rollover) leaves them all null, but a single
 * missing reading type only nulls that one field. */
export interface CurrentReadings {
  at: number | null;
  power_w: number | null;
  import_t1_wh: number | null;
  export_t1_wh: number | null;
  import_t2_wh: number | null;
  export_t2_wh: number | null;
  gas_dm3: number | null;
}

/** € per kWh. */
export interface ElectricityPrices {
  import_t1: number;
  import_t2: number;
  export_t1: number;
  export_t2: number;
}

/** One contract period from p1-web's config. `from`/`until` are inclusive
 * calendar days at the meter ("YYYY-MM-DD"); null only on the first period's `from`
 * and the last period's `until`. The server guarantees the periods join up
 * without gaps or overlaps, so every moment falls in exactly one. */
export interface TariffPeriod {
  from: string | null;
  until: string | null;
  electricity: ElectricityPrices;
  /** € per m³. */
  gas: number;
}
