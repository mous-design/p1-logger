# Store values as integer milli-units and times as UTC epochs

Every value is stored as an integer in W, Wh or dm³, and every time as a Unix epoch in seconds. The meter sends decimal kW, kWh and m³, so the parser shifts the decimals as text and no float is ever involved, which rules out rounding errors. The meter also sends local time with a summer/winter flag; converting it while parsing is the only moment when the hour that occurs twice in autumn can still be told apart.

## Consequences

- Digits beyond the third decimal are cut off, with a warning.
- Local time exists only at the edges, and it is always the meter's: `Europe/Amsterdam`, wherever the dashboard is viewed. A day of usage is a day at the meter, not at the viewer.
- `src/calendar.rs` works out where a day starts and ends, using the timezone database in `chrono-tz`. The raw files, the daily aggregates and the periods in `p1-web` all use it. The browser only formats times and matches tariff periods to local days.
- Values become kW, kWh, m³ or euros only for display, in the frontend.
