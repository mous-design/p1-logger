# Store power as one net value, but keep electricity registers separate

Power aggregates hold one signed value, import minus export, so positive means taking from the grid. Electricity aggregates hold the net value per tariff plus the four import and export registers. Import and export have different prices, and a net value can't be split back into the two.

## Consequences

- The meter occasionally reports import and export power at the same time. Netting hides this in the aggregates; the raw day-files keep both values.
