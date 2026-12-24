# Only p1-aggregate writes the aggregates

`p1-aggregate` is the only process that writes `aggregates.sqlite3`; `p1-web` opens it read-only. We chose this over letting the web server aggregate on demand because it rules out competing writers, rather than having to handle `SQLITE_BUSY`.

## Consequences

- Charts can lag the meter by about an hour, because `p1-aggregate` runs hourly.
- The live readings tile avoids that lag by reading today's raw day-file, also read-only.
