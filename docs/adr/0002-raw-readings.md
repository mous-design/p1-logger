# Keep every raw reading, in one SQLite file per day

`p1-logger` stores every reading at the meter's own one-second rate, in one SQLite file per calendar day at the meter. The aggregates exist to make charts fast, not to replace the raw data: keeping it means aggregates can be rebuilt after a schema change, and meter anomalies can be investigated afterwards.

Up to 0.4.0 a file covered a UTC day, because those all have the same length. But how a moment is written down and where time is cut into days are separate choices. Timestamps in UTC already make sure that no hour is lost or doubled, so a file of 23 or 25 hours does no harm, and a file now holds the same day that the dashboard shows.

Each telegram is inserted in one transaction, because losing a whole telegram is better than keeping part of one. The files use WAL mode with `synchronous=NORMAL`: syncing on every commit stalled the writer on the Pi's SD card.

## Consequences

- After a power cut the database is still consistent, but the most recent commits can be lost.
- Raw data grows by about 56 MB per day. Archived raw files are kept forever unless `--retention-days` is set, and a pruned day can't be re-aggregated.
- Archives from 0.4.0 and older still run from 01:00 or 02:00 Dutch time. Aggregation doesn't depend on which stretch of time a file covers, so they need no conversion.
