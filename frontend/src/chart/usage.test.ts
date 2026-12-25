import assert from "node:assert/strict";
import { test } from "node:test";
import type { ElectricityPoint, ElectricitySeries, GasPoint, GasSeries, TariffPeriod } from "../types";
import { electricityCosts, electricityUsage, gasCost, gasUsage } from "./usage.ts";

const START = Date.UTC(2026, 5, 17, 22) / 1000; // 18 June 2026, 00:00 at the meter
const HOUR = 3600;
const PERIOD = { period: "day", start: START, end: START + 24 * HOUR, previous: START - HOUR, next: null } as const;

function electricitySeries(points: ElectricityPoint[], baseline?: ElectricityPoint): ElectricitySeries {
  return { metric: "electricity", ...PERIOD, baseline, points };
}

function gasSeries(points: GasPoint[], baseline?: GasPoint): GasSeries {
  return { metric: "gas", ...PERIOD, baseline, points };
}

function registers(t: number, importT1: number, exportT1: number, importT2: number, exportT2: number): ElectricityPoint {
  return { t, import_t1_wh: importT1, export_t1_wh: exportT1, import_t2_wh: importT2, export_t2_wh: exportT2 };
}

const BASELINE = registers(START - 300, 10_000, 20_000, 30_000, 40_000);
const FIRST = registers(START, 11_000, 20_500, 30_000, 40_000);
const SECOND = registers(START + HOUR, 11_000, 20_500, 32_000, 44_000);

const FIRST_USAGE = {
  t: START,
  import_t1_wh: 1000,
  export_t1_wh: 500,
  import_t2_wh: 0,
  export_t2_wh: 0,
  net_t1_wh: 500,
  net_t2_wh: 0,
  net_wh: 500,
};
const SECOND_USAGE = {
  t: START + HOUR,
  import_t1_wh: 0,
  export_t1_wh: 0,
  import_t2_wh: 2000,
  export_t2_wh: 4000,
  net_t1_wh: 0,
  net_t2_wh: -2000,
  net_wh: -2000,
};

const ONE_TARIFF: TariffPeriod[] = [
  { from: null, until: null, electricity: { import_t1: 0.2, export_t1: 0.1, import_t2: 0.3, export_t2: 0.05 }, gas: 1.5 },
];
// Changes at 19 June, 00:00 at the meter, which is 18 June, 22:00 UTC.
const MIDNIGHT = START + 24 * HOUR;
const TARIFF_CHANGE: TariffPeriod[] = [
  { from: null, until: "2026-06-18", electricity: { import_t1: 1, export_t1: 0, import_t2: 0, export_t2: 0 }, gas: 1 },
  { from: "2026-06-19", until: null, electricity: { import_t1: 10, export_t1: 0, import_t2: 0, export_t2: 0 }, gas: 10 },
];

/** Summed prices are floats, so compare them to a thousandth of a cent. */
function assertEuros(actual: number, expected: number) {
  assert.ok(Math.abs(actual - expected) < 0.00001, `€${actual} should be €${expected}`);
}

test("the first bucket counts from the baseline", () => {
  const { buckets } = electricityUsage(electricitySeries([FIRST, SECOND], BASELINE));
  assert.deepEqual(buckets, [FIRST_USAGE, SECOND_USAGE]);
});

test("without a baseline the first bucket is left out", () => {
  const { buckets, total } = electricityUsage(electricitySeries([FIRST, SECOND]));
  assert.deepEqual(buckets, [SECOND_USAGE]);
  assert.equal(total.net_wh, -2000);
});

test("an empty series has no usage and no costs", () => {
  const { buckets, total } = electricityUsage(electricitySeries([], BASELINE));
  assert.deepEqual(buckets, []);
  assert.deepEqual(new Set(Object.values(total)), new Set([0]));
  assert.deepEqual(new Set(Object.values(electricityCosts(buckets, ONE_TARIFF))), new Set([0]));

  const gas = gasUsage(gasSeries([]));
  assert.deepEqual(gas, { buckets: [], total_dm3: 0 });
  assert.equal(gasCost(gas.buckets, ONE_TARIFF), 0);
});

test("the total adds up all buckets", () => {
  const { total } = electricityUsage(electricitySeries([FIRST, SECOND], BASELINE));
  assert.deepEqual(total, {
    import_t1_wh: 1000,
    export_t1_wh: 500,
    import_t2_wh: 2000,
    export_t2_wh: 4000,
    net_t1_wh: 500,
    net_t2_wh: -2000,
    net_wh: -1500,
  });
});

test("import and export each have their own price per tariff", () => {
  const { buckets } = electricityUsage(electricitySeries([FIRST, SECOND], BASELINE));
  const costs = electricityCosts(buckets, ONE_TARIFF);
  assertEuros(costs.import_t1_eur, 0.2);
  assertEuros(costs.export_t1_eur, 0.05);
  assertEuros(costs.import_t2_eur, 0.6);
  assertEuros(costs.export_t2_eur, 0.2);
  assertEuros(costs.net_t1_eur, 0.15);
  assertEuros(costs.net_t2_eur, 0.4);
  assertEuros(costs.net_eur, 0.55);
});

test("the price changes at midnight at the meter", () => {
  const points = [
    registers(MIDNIGHT - HOUR, 1000, 0, 0, 0),
    registers(MIDNIGHT, 2000, 0, 0, 0),
  ];
  const { buckets } = electricityUsage(electricitySeries(points, registers(MIDNIGHT - 2 * HOUR, 0, 0, 0, 0)));
  assertEuros(electricityCosts(buckets, TARIFF_CHANGE).import_t1_eur, 1 + 10);
});

test("gas has usage, a total and a cost", () => {
  const points = [
    { t: MIDNIGHT - HOUR, import_dm3: 5200 },
    { t: MIDNIGHT, import_dm3: 5500 },
  ];
  const { buckets, total_dm3 } = gasUsage(gasSeries(points, { t: MIDNIGHT - 2 * HOUR, import_dm3: 5000 }));
  assert.deepEqual(buckets, [
    { t: MIDNIGHT - HOUR, usage_dm3: 200 },
    { t: MIDNIGHT, usage_dm3: 300 },
  ]);
  assert.equal(total_dm3, 500);
  assertEuros(gasCost(buckets, TARIFF_CHANGE), 0.2 + 3);
});
