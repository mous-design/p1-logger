# Store values as integer milli-units and times as UTC epochs

Every value is stored as an integer in W, Wh or dm³, and every time as a Unix epoch in seconds. The meter sends decimal kW, kWh and m³, so the parser shifts the decimals as text and no float is ever involved, which rules out rounding errors. The meter also sends local time with a summer/winter flag; converting it while parsing is the only moment when the hour that occurs twice in autumn can still be told apart.

## Consequences

- Digits beyond the third decimal are cut off, with a warning.
- Local time exists only at the edges. The browser sends its UTC offset and matches tariff periods to local days, because the server has no timezone database.
- Values become kW, kWh, m³ or euros only for display, in the frontend.
