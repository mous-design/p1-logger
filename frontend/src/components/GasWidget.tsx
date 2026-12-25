import { useMemo } from "react";
import { gasUsage } from "../chart/usage";
import { MiniChart } from "../chart/MiniChart";
import { useTodaySeries } from "../hooks/useTodaySeries";
import { formatM3, GAS_SERIES, GAS_Y_DOMAIN } from "../chart/gas";
import { WidgetTile } from "./WidgetTile";

export function GasWidget({ onOpen }: { onOpen: () => void }) {
  const { data, loading, error } = useTodaySeries("gas");
  const buckets = useMemo(() => (data?.metric === "gas" ? gasUsage(data).buckets : []), [data]);

  return (
    <WidgetTile title="Gasverbruik" onOpen={onOpen} loading={loading} error={error}>
      {data?.metric === "gas" && <MiniChart points={buckets} series={GAS_SERIES} height={280} formatY={formatM3} yDomain={GAS_Y_DOMAIN} usage />}
    </WidgetTile>
  );
}
