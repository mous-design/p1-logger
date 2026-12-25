import assert from "node:assert/strict";
import { test } from "node:test";
import { formatHeader, formatTick } from "./chart/ticks.ts";
import { formatTime, localDay } from "./localTime.ts";

// `npm test` runs in another time zone than the meter's (see package.json),
// so these fail as soon as something uses the viewer's own zone.

const epoch = (iso: string) => Date.parse(iso) / 1000;

test("the tests run outside the meter's time zone", () => {
  assert.notEqual(new Date("2026-07-16T00:00:00+02:00").getHours(), 0);
});

test("a day starts at midnight at the meter, in summer and winter", () => {
  assert.equal(localDay(epoch("2026-07-15T23:59:59+02:00")), "2026-07-15");
  assert.equal(localDay(epoch("2026-07-16T00:00:00+02:00")), "2026-07-16");
  assert.equal(localDay(epoch("2026-01-15T23:59:59+01:00")), "2026-01-15");
  assert.equal(localDay(epoch("2026-01-16T00:00:00+01:00")), "2026-01-16");
});

test("the hour that occurs twice in October has the same time and day", () => {
  for (const t of [epoch("2026-10-25T02:30:00+02:00"), epoch("2026-10-25T02:30:00+01:00")]) {
    assert.equal(formatTime(t), "02:30");
    assert.equal(localDay(t), "2026-10-25");
  }
});

test("the header names the period at the meter", () => {
  const july = epoch("2026-07-01T00:00:00+02:00");
  const january = epoch("2022-01-01T00:00:00+01:00");
  assert.equal(formatHeader("power", "day", july), "Vermogen op woensdag 1 juli 2026");
  assert.equal(formatHeader("power", "week", july), "Vermogen in de week van 1 juli 2026");
  assert.equal(formatHeader("gas", "month", july), "Gasverbruik in de maand juli 2026");
  assert.equal(formatHeader("gas", "year", january), "Gasverbruik in het jaar 2022");
  assert.equal(formatHeader("gas", "5year", january), "Gasverbruik in de jaren 2022-2026");
});

test("ticks show the time or date at the meter", () => {
  const july = epoch("2026-07-01T00:00:00+02:00");
  assert.equal(formatTick("day", july), "00:00");
  assert.equal(formatTick("week", july), "wo 1-7");
  assert.equal(formatTick("month", july), "1-7");
  assert.equal(formatTick("5year", july), "1-7-2026");
});
