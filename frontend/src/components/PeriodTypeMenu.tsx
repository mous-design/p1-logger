import { usePopupMenu } from "../hooks/usePopupMenu";
import { PERIODS, type Period } from "../types";

const LABEL: Record<Period, string> = {
  day: "Dag",
  week: "Week",
  month: "Maand",
  year: "Jaar",
  "5year": "5 jaar",
};

interface PeriodTypeMenuProps {
  period: Period;
  onSelect: (period: Period) => void;
}

/** Popup period-type picker, same interaction/visual pattern as the
 * dashboard's cog menu (DashboardHeader.tsx) -- click to open, click
 * outside to close, .widget-toggle-menu's own popup styling reused as-is.
 * The trigger itself deliberately stays a plain, unstyled <button> (no
 * className) so it looks exactly like the "Vandaag" button next to it,
 * not like an icon button. */
export function PeriodTypeMenu({ period, onSelect }: PeriodTypeMenuProps) {
  const { open, setOpen, menuRef } = usePopupMenu();

  return (
    <div className="period-type-menu" ref={menuRef}>
      <button type="button" onClick={() => setOpen((o) => !o)}>
        {LABEL[period]}
      </button>
      {open && (
        <div className="widget-toggle-menu">
          {PERIODS.map((p) => (
            <button
              key={p}
              type="button"
              disabled={p === period}
              onClick={() => {
                onSelect(p);
                setOpen(false);
              }}
            >
              {LABEL[p]}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}
