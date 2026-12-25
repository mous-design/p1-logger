import { useMemo, useState } from "react";
import { CartesianGrid, Line, LineChart, ReferenceLine, ResponsiveContainer, Tooltip, XAxis, YAxis } from "recharts";
import { electricityCosts, electricityUsage } from "../chart/usage";
import { usageLineProps } from "../chart/usageLine";
import { tooltipProps } from "../chart/tooltip";
import { computeTicks, computeValueTicks, formatTick } from "../chart/ticks";
import { useAxisZoom } from "../chart/useAxisZoom";
import { AXIS_TICK_FONT_SIZE, CHART_MARGIN, X_AXIS_HEIGHT, Y_AXIS_WIDTH } from "../chart/zoom";
import { AxisScrollbar } from "../chart/AxisScrollbar";
import {
  ELECTRICITY_COMBINED_SERIES,
  ELECTRICITY_SERIES,
  ELECTRICITY_Y_DOMAIN,
  formatKwh,
} from "../chart/electricity";
import { computeYDomain } from "../chart/range";
import { ZoomIconGutter } from "../chart/ZoomIconGutter";
import type { ElectricitySeries } from "../types";
import { formatEuro, formatMilli } from "../chart/format";
import { useTariffs } from "../hooks/useTariffs";

const ELECTRICITY_DETAIL_SERIES = [...ELECTRICITY_SERIES, ...ELECTRICITY_COMBINED_SERIES] as const;
const ELECTRICITY_KEYS = ELECTRICITY_DETAIL_SERIES.map((s) => s.dataKey);

// Only the combined total on by default -- T1/T2 individually mostly
// matters when you're specifically comparing tariffs, not for the everyday
// "how much did I use" glance.
const HIDDEN_BY_DEFAULT = new Set(["net_t1_wh", "net_t2_wh"]);

const formatTooltipValueKwh = (wh: number) => formatMilli(wh, "kWh", 3);

// A standalone headline number gets more precision than an axis tick does --
// no shared-width constraint to worry about here.
function formatKwhSummary(wh: number): string {
  return formatMilli(wh, "kWh", 2);
}

// kWh with its price after it: `eur` undefined means no tariffs are
// configured (no price shown at all).
function formatKwhWithEuro(wh: number, eur: number | undefined): string {
  if (eur === undefined) return formatKwhSummary(wh);
  return `${formatKwhSummary(wh)} (${formatEuro(eur)})`;
}

export function ElectricityChart({ series }: { series: ElectricitySeries }) {
  const { period, start, end } = series;
  const { buckets, total } = useMemo(() => electricityUsage(series), [series]);
  const tariffs = useTariffs();
  // Null without tariffs, so `costs?.net_eur` reads as undefined ("no price
  // shown").
  const costs = useMemo(() => (tariffs ? electricityCosts(buckets, tariffs) : null), [buckets, tariffs]);
  const domainY = useMemo(() => computeYDomain(buckets, ELECTRICITY_KEYS, ELECTRICITY_Y_DOMAIN), [buckets]);
  const {
    rangeX,
    rangeY,
    domainX,
    setRangeX,
    setRangeY,
    pageX,
    pageY,
    zoomInX,
    zoomOutX,
    resetX,
    zoomInY,
    zoomOutY,
    resetY,
    canZoomInX,
    canZoomOutX,
    canResetX,
    canZoomInY,
    canZoomOutY,
    canResetY,
  } = useAxisZoom({ start, end }, domainY);
  const ticks = useMemo(() => computeTicks(rangeX.start, rangeX.end), [rangeX.start, rangeX.end]);
  const valueTicks = useMemo(() => computeValueTicks(rangeY.start, rangeY.end, 8), [rangeY.start, rangeY.end]);
  const [hiddenKeys, setHiddenKeys] = useState<Set<string>>(HIDDEN_BY_DEFAULT);

  function toggleSeries(dataKey: string) {
    setHiddenKeys((prev) => {
      const next = new Set(prev);
      if (next.has(dataKey)) {
        next.delete(dataKey);
      } else {
        next.add(dataKey);
      }
      return next;
    });
  }

  return (
    <div>
      <p className="sign-legend">Positief = verbruik (import), negatief = teruglevering (export)</p>
      {/* Per tariff, delivered and used separately -- what's needed to price
          a period, since delivering and using are paid at different rates. */}
      <p className="register-totals">
        T1: geleverd {formatKwhWithEuro(total.export_t1_wh, costs?.export_t1_eur)}, verbruikt{" "}
        {formatKwhWithEuro(total.import_t1_wh, costs?.import_t1_eur)}, totaal {formatKwhWithEuro(total.net_t1_wh, costs?.net_t1_eur)}
      </p>
      <p className="register-totals">
        T2: geleverd {formatKwhWithEuro(total.export_t2_wh, costs?.export_t2_eur)}, verbruikt{" "}
        {formatKwhWithEuro(total.import_t2_wh, costs?.import_t2_eur)}, totaal {formatKwhWithEuro(total.net_t2_wh, costs?.net_t2_eur)}
      </p>
      <p className="net-total">
        Totaal: {formatKwhWithEuro(total.net_wh, costs?.net_eur)}
      </p>
      <div className="series-toggle-row">
        {ELECTRICITY_DETAIL_SERIES.map((s) => {
          const active = !hiddenKeys.has(s.dataKey);
          return (
            <button
              key={s.dataKey}
              type="button"
              className="series-toggle"
              style={{ color: active ? s.color : "#bbb" }}
              onClick={() => toggleSeries(s.dataKey)}
            >
              <span className="series-toggle-dot" style={{ background: active ? s.color : "#ddd" }} />
              {s.name}
            </button>
          );
        })}
      </div>
      <div className="chart-area">
        <AxisScrollbar orientation="vertical" domain={domainY} range={rangeY} onChange={setRangeY} onPage={pageY} />
        <ZoomIconGutter
          className="zoom-icon-gutter-vertical"
          canZoomIn={canZoomInY}
          canZoomOut={canZoomOutY}
          canReset={canResetY}
          onZoomIn={zoomInY}
          onZoomOut={zoomOutY}
          onReset={resetY}
        />
        <div className="chart-area-plot">
            <ResponsiveContainer width="100%" height={360}>
              <LineChart data={buckets} margin={CHART_MARGIN}>
                <CartesianGrid strokeDasharray="3 3" />
                <XAxis
                  dataKey="t"
                  type="number"
                  height={X_AXIS_HEIGHT}
                  domain={[rangeX.start, rangeX.end]}
                  ticks={ticks}
                  tickFormatter={(t: number) => formatTick(period, t)}
                  allowDataOverflow
                  tick={{ fontSize: AXIS_TICK_FONT_SIZE }}
                />
                <YAxis
                  width={Y_AXIS_WIDTH}
                  domain={[rangeY.start, rangeY.end]}
                  ticks={valueTicks}
                  allowDataOverflow
                  tickFormatter={formatKwh}
                  tick={{ fontSize: AXIS_TICK_FONT_SIZE }}
                />
                <ReferenceLine y={0} className="zero-line" />
                <Tooltip {...tooltipProps("Toename meterstand", period, formatTooltipValueKwh, { withTime: true, showSeriesName: true })} />
                {ELECTRICITY_DETAIL_SERIES.map((s) => (
                  <Line
                    key={s.dataKey}
                    dataKey={s.dataKey}
                    {...usageLineProps(s.color)}
                    name={s.name}
                    hide={hiddenKeys.has(s.dataKey)}
                    isAnimationActive={false}
                  />
                ))}
              </LineChart>
            </ResponsiveContainer>
          </div>
        <ZoomIconGutter
          className="zoom-icon-gutter-horizontal"
          canZoomIn={canZoomInX}
          canZoomOut={canZoomOutX}
          canReset={canResetX}
          onZoomIn={zoomInX}
          onZoomOut={zoomOutX}
          onReset={resetX}
        />
        <AxisScrollbar orientation="horizontal" domain={domainX} range={rangeX} onChange={setRangeX} onPage={pageX} />
      </div>
    </div>
  );
}
