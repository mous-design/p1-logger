import type { ElectricitySeries, GasSeries, Metric, Period, PowerSeries, Series } from "../types";

async function fetchSeries<T extends Series>(metric: Metric, period: Period, anchor: number): Promise<T> {
  const response = await fetch(`/api/series/${metric}?period=${period}&anchor=${anchor}`);
  if (!response.ok) {
    const body = await response.json().catch(() => ({ error: response.statusText }));
    throw new Error(body.error ?? `request failed: ${response.status}`);
  }
  return response.json();
}

export function fetchPowerSeries(period: Period, anchor: number): Promise<PowerSeries> {
  return fetchSeries<PowerSeries>("power", period, anchor);
}

export function fetchElectricitySeries(period: Period, anchor: number): Promise<ElectricitySeries> {
  return fetchSeries<ElectricitySeries>("electricity", period, anchor);
}

export function fetchGasSeries(period: Period, anchor: number): Promise<GasSeries> {
  return fetchSeries<GasSeries>("gas", period, anchor);
}
