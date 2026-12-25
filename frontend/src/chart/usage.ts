import { localDay } from "../localTime.ts";
import type { ElectricityPoint, ElectricitySeries, GasPoint, GasSeries, TariffPeriod } from "../types";

// The API sends registers: running totals since the meter's install. What the
// dashboard shows is usage, how much a register went up in each bucket.
// Everything else (totals, euros) is derived from that usage, never from the
// registers again, so the kWh and the euros always cover the same buckets.

/** Each bucket's registers, with the registers just before that bucket. The
 * first bucket counts from the baseline. Without one its usage is unknown,
 * so it is left out. */
function withPrevious<P>({ baseline, points }: { baseline?: P; points: P[] }): { previous: P; point: P }[] {
  const registers = baseline ? [baseline, ...points] : points;
  return registers.slice(1).map((point, i) => ({ previous: registers[i], point }));
}

function sum<B>(buckets: B[], amount: (bucket: B) => number): number {
  return buckets.reduce((total, bucket) => total + amount(bucket), 0);
}

export interface ElectricityUsage {
  import_t1_wh: number;
  export_t1_wh: number;
  import_t2_wh: number;
  export_t2_wh: number;
  /** Import minus export, so negative means delivered to the grid. */
  net_t1_wh: number;
  net_t2_wh: number;
  /** T1 and T2 together. */
  net_wh: number;
}

export interface ElectricityUsageBucket extends ElectricityUsage {
  t: number;
}

function electricityBucketUsage(previous: ElectricityPoint, point: ElectricityPoint): ElectricityUsageBucket {
  const import_t1_wh = point.import_t1_wh - previous.import_t1_wh;
  const export_t1_wh = point.export_t1_wh - previous.export_t1_wh;
  const import_t2_wh = point.import_t2_wh - previous.import_t2_wh;
  const export_t2_wh = point.export_t2_wh - previous.export_t2_wh;
  const net_t1_wh = import_t1_wh - export_t1_wh;
  const net_t2_wh = import_t2_wh - export_t2_wh;
  return { t: point.t, import_t1_wh, export_t1_wh, import_t2_wh, export_t2_wh, net_t1_wh, net_t2_wh, net_wh: net_t1_wh + net_t2_wh };
}

export function electricityUsage(series: ElectricitySeries): { buckets: ElectricityUsageBucket[]; total: ElectricityUsage } {
  const buckets = withPrevious(series).map(({ previous, point }) => electricityBucketUsage(previous, point));
  const total = {
    import_t1_wh: sum(buckets, (b) => b.import_t1_wh),
    export_t1_wh: sum(buckets, (b) => b.export_t1_wh),
    import_t2_wh: sum(buckets, (b) => b.import_t2_wh),
    export_t2_wh: sum(buckets, (b) => b.export_t2_wh),
    net_t1_wh: sum(buckets, (b) => b.net_t1_wh),
    net_t2_wh: sum(buckets, (b) => b.net_t2_wh),
    net_wh: sum(buckets, (b) => b.net_wh),
  };
  return { buckets, total };
}

/** Named differently from GasPoint's register, so the compiler rejects a
 * register where usage is expected. */
export interface GasUsageBucket {
  t: number;
  usage_dm3: number;
}

function gasBucketUsage(previous: GasPoint, point: GasPoint): GasUsageBucket {
  return { t: point.t, usage_dm3: point.import_dm3 - previous.import_dm3 };
}

export function gasUsage(series: GasSeries): { buckets: GasUsageBucket[]; total_dm3: number } {
  const buckets = withPrevious(series).map(({ previous, point }) => gasBucketUsage(previous, point));
  return { buckets, total_dm3: sum(buckets, (b) => b.usage_dm3) };
}

/** The period covering the local day of `t`. Never missing: p1-web refuses
 * to start with periods that don't cover the whole timeline, so a miss here
 * is a real bug, not a configuration state to handle. */
function tariffAt(tariffs: TariffPeriod[], t: number): TariffPeriod {
  const day = localDay(t);
  const period = tariffs.find((p) => (p.from === null || p.from <= day) && (p.until === null || day <= p.until));
  if (!period) throw new Error(`no tariff period covers ${day}`);
  return period;
}

// Priced bucket by bucket, not as one period total x one price: a period
// can span a tariff change, and each bucket has to count at the price that
// held on its own day.

/** Export is what it earned, as a positive amount. */
export interface ElectricityCosts {
  import_t1_eur: number;
  export_t1_eur: number;
  import_t2_eur: number;
  export_t2_eur: number;
  /** Import minus export, so negative means earned. */
  net_t1_eur: number;
  net_t2_eur: number;
  /** T1 and T2 together. */
  net_eur: number;
}

export function electricityCosts(buckets: ElectricityUsageBucket[], tariffs: TariffPeriod[]): ElectricityCosts {
  let import_t1_eur = 0;
  let export_t1_eur = 0;
  let import_t2_eur = 0;
  let export_t2_eur = 0;
  for (const bucket of buckets) {
    const prices = tariffAt(tariffs, bucket.t).electricity;
    import_t1_eur += (bucket.import_t1_wh / 1000) * prices.import_t1;
    export_t1_eur += (bucket.export_t1_wh / 1000) * prices.export_t1;
    import_t2_eur += (bucket.import_t2_wh / 1000) * prices.import_t2;
    export_t2_eur += (bucket.export_t2_wh / 1000) * prices.export_t2;
  }
  const net_t1_eur = import_t1_eur - export_t1_eur;
  const net_t2_eur = import_t2_eur - export_t2_eur;
  return { import_t1_eur, export_t1_eur, import_t2_eur, export_t2_eur, net_t1_eur, net_t2_eur, net_eur: net_t1_eur + net_t2_eur };
}

export function gasCost(buckets: GasUsageBucket[], tariffs: TariffPeriod[]): number {
  return sum(buckets, (b) => (b.usage_dm3 / 1000) * tariffAt(tariffs, b.t).gas);
}
