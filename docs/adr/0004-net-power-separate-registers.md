# Store power as one net value, but keep electricity registers separate

Power aggregates hold one signed value, import minus export, so positive means taking from the grid. Electricity aggregates hold the four import and export registers per tariff, without a net value. Import and export have different prices, and a net value can't be split back into the two. The other way round is easy: net usage is import minus export, calculated where it is shown.

## Consequences

- The meter occasionally reports import and export power at the same time. Netting hides this in the aggregates; the raw day-files keep both values.
