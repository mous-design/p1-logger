import { useMemo } from "react";
import { electricityUsage } from "../chart/usage";
import { MiniChart } from "../chart/MiniChart";
import { useTodaySeries } from "../hooks/useTodaySeries";
import { ELECTRICITY_COMBINED_SERIES, ELECTRICITY_Y_DOMAIN, formatKwh } from "../chart/electricity";
import { WidgetTile } from "./WidgetTile";

export function ElectricityWidget({ onOpen }: { onOpen: () => void }) {
  const { data, loading, error } = useTodaySeries("electricity");
  const buckets = useMemo(() => (data?.metric === "electricity" ? electricityUsage(data).buckets : []), [data]);

  return (
    <WidgetTile title="Elektraverbruik" onOpen={onOpen} loading={loading} error={error}>
      {data?.metric === "electricity" && (
        <MiniChart points={buckets} series={ELECTRICITY_COMBINED_SERIES} height={280} formatY={formatKwh} yDomain={ELECTRICITY_Y_DOMAIN} usage />
      )}
    </WidgetTile>
  );
}
