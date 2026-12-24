# Keep every raw reading, in one SQLite file per UTC day

`p1-logger` stores every reading at the meter's own one-second rate, in one SQLite file per UTC calendar day. The aggregates exist to make charts fast, not to replace the raw data: keeping it means aggregates can be rebuilt after a schema change, and meter anomalies can be investigated afterwards. UTC days all have the same length, so a file boundary never depends on daylight saving time.

Each telegram is inserted in one transaction, because losing a whole telegram is better than keeping part of one. The files use WAL mode with `synchronous=NORMAL`: syncing on every commit stalled the writer on the Pi's SD card.

## Consequences

- After a power cut the database is still consistent, but the most recent commits can be lost.
- Raw data grows by about 56 MB per day. Archived day-files are kept forever unless `--retention-days` is set, and a pruned day can't be re-aggregated.
- A UTC day isn't a local day. Daily power buckets start at 01:00 or 02:00 Dutch time.
- A gas capture can end up in the day-file after the day it belongs to; see [aggregation](../aggregation.md#gas).
