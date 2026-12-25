import { PeriodTypeMenu } from "./PeriodTypeMenu";
import { nowSeconds } from "../localTime";
import type { Period, PeriodBounds } from "../types";

// Label for the "jump to now" button, shaped per period so it reads right
// regardless of which one is selected ("Vandaag" would be wrong for "Jaar").
const CURRENT_LABEL: Record<Period, string> = {
  day: "Vandaag",
  week: "Deze week",
  month: "Deze maand",
  year: "Dit jaar",
  "5year": "Laatste 5 jaar",
};

interface PeriodSelectorProps {
  period: Period;
  anchor: number;
  /** Null until p1-web has answered for this period and anchor. */
  bounds: PeriodBounds | null;
  onSelect: (period: Period, anchor: number) => void;
}

/** Owns both prev/current/next navigation through the selected period and,
 * to its right, the period-type dropdown (day/week/month/year/5year).
 * Switching period keeps the same underlying anchor instant -- e.g.
 * viewing "3 augustus" in Dag and switching to Maand lands on augustus
 * 2026, not necessarily the current month. */
export function PeriodSelector({ period, anchor, bounds, onSelect }: PeriodSelectorProps) {
  const now = nowSeconds();
  const isCurrent = bounds !== null && bounds.start <= now && now < bounds.end;
  const previous = bounds?.previous ?? null;
  const next = bounds?.next ?? null;

  return (
    <>
      <div className="period-selector">
        <button
          type="button"
          aria-label="Vorige periode"
          disabled={previous === null}
          onClick={() => previous !== null && onSelect(period, previous)}
        >
          ◀
        </button>
        <button type="button" className="period-current-button" disabled={isCurrent} onClick={() => onSelect(period, now)}>
          {CURRENT_LABEL[period]}
        </button>
        <button
          type="button"
          aria-label="Volgende periode"
          disabled={next === null}
          onClick={() => next !== null && onSelect(period, next)}
        >
          ▶
        </button>
      </div>
      <PeriodTypeMenu period={period} onSelect={(nextPeriod) => onSelect(nextPeriod, anchor)} />
    </>
  );
}
