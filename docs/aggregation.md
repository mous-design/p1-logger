# Aggregation

How `p1-aggregate` turns raw day-files into the tables in `aggregates.sqlite3`. The schema itself is in [`src/aggregate.rs`](../src/aggregate.rs).

## Tables

| Table | Bucket | Contents |
|---|---|---|
| `power_1min` | 1 minute | Minimum, average and maximum net power |
| `power_1day` | 1 day at the meter: 23, 24 or 25 hours | Minimum, average and maximum net power |
| `meter_electricity_5min` | 5 minutes | Last value of the four registers: import and export, T1 and T2 |
| `meter_gas_5min` | 5 minutes | Gas register at the end of the bucket |

Why these resolutions: [ADR 0005](adr/0005-five-minute-meter-buckets.md). Why net power but separate registers: [ADR 0004](adr/0004-net-power-separate-registers.md).

History from before 0.3.0 may have only one bucket per hour in the two `meter_` tables: their day-file was already pruned when [`src/migration.rs`](../src/migration.rs) upgraded the hourly tables of older releases.

`p1-web` picks the resolution per view:

| View | Power | Electricity and gas |
|---|---|---|
| Day | 1 minute | 5 minutes |
| Week | 1 minute | 1 hour, derived |
| Month and longer | 1 day | 1 hour, derived |

## Processing a day-file

The date in a day-file's name only decides whether the day is over and when the archive may be pruned. Which stretch of time the file covers makes no difference:

1. Its readings are summarised into 1-minute and 5-minute buckets. Each bucket replaces the stored one.
2. Every day that those minutes fall in is rebuilt from `power_1min`. A day's average is therefore the average of its minutes.

Both steps are one transaction, and running it again gives the same result. Today's day-file is processed again every hour. A completed day is processed once more and then moved to `processed/`.

If a telegram is stored for a day that is already in `processed/`, `p1-logger` starts a new day-file for it. The next run adds the archived readings to that file, aggregates all of it again and replaces the archive with it. Late readings that are identical to an archived one are left out. The run logs a warning with the number of readings it added.

## Power and electricity

- If a type has several readings with the same timestamp, the last one counts. See [skipped and doubled seconds](dsmr5.md#skipped-and-doubled-seconds).
- Import and export power are paired by timestamp. A reading without its counterpart is left out of the net values and logged once, when the day is completed.
- An electricity bucket needs all four registers, but their last readings may have different timestamps. A bucket that misses a register is left out and logged once, when the day is completed.

## Gas

The gas meter takes a capture every five minutes, but its timestamp can be a few seconds early or late, such as `07:19:59` or `07:25:08`. The timestamp is therefore rounded to the nearest five-minute mark. A capture at mark M gives the register at the end of bucket `[M − 5 min, M)`.

The capture that closes a day's last bucket (23:55) is taken at midnight, so it is only in the next day's file. Processing that file adds the bucket. The next file also repeats the capture before it, with the same value.

A capture that is more than 15 minutes older than the file's first telegram, or newer than its last, has a wrong timestamp. It is left out and logged once, when the day is completed.

The meter sometimes misses a capture, leaving one to three buckets empty. The usage then shows up in the next bucket that has data.
