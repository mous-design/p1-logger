use crate::calendar::Calendar;
use chrono::{Days, NaiveDate};
use rusqlite::{Connection, Result, Transaction};
use std::collections::HashMap;
use std::path::Path;

const SECONDS_PER_MINUTE: i64 = 60;

/// Bucket size of the meter-register tables (`meter_electricity_5min`,
/// `meter_gas_5min`). Five minutes because that's how often the gas meter
/// reports a new reading -- finer gas buckets would only repeat values.
/// Electricity uses the same size, so both share one shape end to end.
/// Coarser views (an hour, ...) are derived from these at query time.
pub const METER_BUCKET_SECONDS: i64 = 5 * SECONDS_PER_MINUTE;

pub struct PowerBucket {
    pub bucket_start: i64,
    pub min_w: i64,
    pub avg_w: i64,
    pub max_w: i64,
}

pub struct ElectricityMeterBucket {
    pub bucket_start: i64,
    pub import_t1_wh: i64,
    pub export_t1_wh: i64,
    pub import_t2_wh: i64,
    pub export_t2_wh: i64,
}

pub struct GasMeterBucket {
    pub bucket_start: i64,
    pub import_dm3: i64,
}

/// The buckets that the readings of one raw day-file fill.
struct DayFileBuckets {
    power_1min: Vec<PowerBucket>,
    meter_electricity_5min: Vec<ElectricityMeterBucket>,
    meter_gas_5min: Vec<GasMeterBucket>,
}

/// Reads every (timestamp, value) row for one OBIS-derived type, in
/// timestamp order.
fn read_series_sorted(conn: &Connection, kind: &str) -> Result<Vec<(i64, i64)>> {
    let mut stmt = conn.prepare("SELECT timestamp, value FROM readings WHERE type = ?1 ORDER BY timestamp")?;
    stmt.query_map([kind], |row| Ok((row.get(0)?, row.get(1)?)))?.collect()
}

/// Collapses consecutive rows sharing the same timestamp down to the last
/// one seen for it. `series` must already be sorted by timestamp (as
/// `read_series_sorted` guarantees), so duplicates are always adjacent.
///
/// Real cause, confirmed by inspecting the raw data behind a batch of
/// "no matching export" warnings: telegram timing jitter occasionally lands
/// two transmissions on the same labelled second, while the neighbouring
/// second goes empty -- the same underlying jitter as the long-known
/// "missing seconds" gaps, just showing up as a double instead of a gap
/// this time. Without this, a duplicate silently desyncs `net_series_sorted`
/// even though the intent (keep the freshest reading) is unambiguous.
fn dedup_last_per_timestamp(series: Vec<(i64, i64)>) -> Vec<(i64, i64)> {
    let mut result: Vec<(i64, i64)> = Vec::with_capacity(series.len());
    for (timestamp, value) in series {
        match result.last_mut() {
            Some((last_timestamp, last_value)) if *last_timestamp == timestamp => *last_value = value,
            _ => result.push((timestamp, value)),
        }
    }
    result
}

/// Pairs up `import_kind`/`export_kind` rows sharing the same timestamp into
/// a signed, timestamp-ordered net series (positive = import, negative =
/// export). Used for net power (P-import/P-export). Import and export power
/// are almost never nonzero together (see docs/dsmr5.md for the rare
/// exception).
/// Every valid telegram carries both fields of a pair with the same
/// timestamp, so a value on one side with nothing on the other is
/// unexpected.
///
/// `quiet` suppresses the anomaly warnings below without changing what gets
/// computed -- see `store_day_file`'s doc comment for why: today's still-growing
/// file gets recomputed hourly, so every anomaly in it (real or just a
/// symptom of the day being incomplete) would otherwise get logged again
/// and again, all day, for the exact same underlying cause.
fn net_series_sorted(conn: &Connection, import_kind: &str, export_kind: &str, quiet: bool) -> Result<Vec<(i64, i64)>> {
    let imports = dedup_last_per_timestamp(read_series_sorted(conn, import_kind)?);
    // For exports: convert vec to hashmap for O(1) lookup. Explicit dedup
    // here too even though collect() into a HashMap already keeps only the
    // last value per key by itself -- doing it via the same named function
    // as imports makes that "last wins" choice visible, not an incidental
    // side effect of picking a HashMap.
    let mut exports: HashMap<i64, i64> =
        dedup_last_per_timestamp(read_series_sorted(conn, export_kind)?).into_iter().collect();

    let mut net = Vec::with_capacity(imports.len());
    for (timestamp, import) in imports {
        match exports.remove(&timestamp) {
            Some(export) => net.push((timestamp, import - export)),
            None if quiet => {}
            None => {
                log::warn!("{import_kind} at {timestamp} has no matching {export_kind}; skipped from net aggregates")
            }
        }
    }
    if !quiet {
        for orphan_timestamp in exports.into_keys() {
            log::warn!(
                "{export_kind} at {orphan_timestamp} has no matching {import_kind}; skipped from net aggregates"
            );
        }
    }
    if !net.is_sorted_by_key(|(timestamp, _)| *timestamp) {
        if !quiet {
            log::warn!(
                "net {import_kind}/{export_kind} series wasn't sorted by timestamp as expected; \
                 downstream bucketing assumes ascending order, so sorting now to avoid silently wrong buckets"
            );
        }
        net.sort_unstable_by_key(|(timestamp, _)| *timestamp);
    }
    Ok(net)
}

/// Buckets an ordered (timestamp, value) series into fixed-size,
/// bucket-aligned windows with min/avg/max.
fn bucket_power(series: &[(i64, i64)], bucket_size: i64) -> Vec<PowerBucket> {
    let mut buckets: Vec<PowerBucket> = Vec::new();
    let mut current_start: i64 = i64::MIN; // i64::MIN as "no bucket started yet" sentinel
    let mut min_w = i64::MAX;
    let mut max_w = i64::MIN;
    let mut sum: i64 = 0;
    let mut count: i64 = 0;

    for &(timestamp, value) in series {
        let bucket_start = timestamp.div_euclid(bucket_size) * bucket_size;
        if bucket_start != current_start {
            if count > 0 {
                buckets.push(PowerBucket { bucket_start: current_start, min_w, avg_w: sum.div_euclid(count), max_w });
            }
            current_start = bucket_start;
            min_w = value;
            max_w = value;
            sum = value;
            count = 1;
        } else {
            min_w = min_w.min(value);
            max_w = max_w.max(value);
            sum += value;
            count += 1;
        }
    }
    if count > 0 {
        buckets.push(PowerBucket { bucket_start: current_start, min_w, avg_w: sum.div_euclid(count), max_w });
    }
    buckets
}

/// The last (highest-timestamp) value per `bucket_size` bucket -- a
/// snapshot, not an aggregate: a cumulative meter reading only ever needs
/// "what did it read at the end of this bucket", not min/avg/max. Same
/// track-current-then-commit-on-transition shape as `bucket_power`: `series`
/// is sorted, so only the value right before a bucket changes ever needs to
/// be committed, not every reading along the way.
fn last_value_per_bucket(series: Vec<(i64, i64)>, bucket_size: i64) -> HashMap<i64, i64> {
    let mut last: HashMap<i64, i64> = HashMap::new();
    let mut current_start: i64 = i64::MIN; // sentinel: no hour started yet
    let mut current_value: i64 = 0;

    for (timestamp, value) in series {
        let bucket_start = timestamp.div_euclid(bucket_size) * bucket_size;
        if bucket_start != current_start {
            if current_start != i64::MIN {
                last.insert(current_start, current_value);
            }
            current_start = bucket_start;
        }
        current_value = value;
    }
    if current_start != i64::MIN {
        last.insert(current_start, current_value);
    }
    last
}

fn electricity_meter_buckets(conn: &Connection, quiet: bool) -> Result<Vec<ElectricityMeterBucket>> {
    let register = |kind: &str| -> Result<HashMap<i64, i64>> {
        Ok(last_value_per_bucket(read_series_sorted(conn, kind)?, METER_BUCKET_SECONDS))
    };
    let import_t1 = register("E-import-T1")?;
    let export_t1 = register("E-export-T1")?;
    let import_t2 = register("E-import-T2")?;
    let export_t2 = register("E-export-T2")?;

    // Every telegram holds all four registers, so they normally cover the
    // same buckets. Taking the buckets of all four lets one that misses a
    // register leave a warning, instead of disappearing silently.
    let mut bucket_starts: Vec<i64> = [&import_t1, &export_t1, &import_t2, &export_t2]
        .into_iter()
        .flat_map(|values| values.keys().copied())
        .collect();
    bucket_starts.sort_unstable();
    bucket_starts.dedup();

    Ok(bucket_starts
        .into_iter()
        .filter_map(|bucket_start| {
            let at = |values: &HashMap<i64, i64>| values.get(&bucket_start).copied();
            match (at(&import_t1), at(&export_t1), at(&import_t2), at(&export_t2)) {
                (Some(import_t1_wh), Some(export_t1_wh), Some(import_t2_wh), Some(export_t2_wh)) => {
                    Some(ElectricityMeterBucket {
                        bucket_start,
                        import_t1_wh,
                        export_t1_wh,
                        import_t2_wh,
                        export_t2_wh,
                    })
                }
                _ => {
                    if !quiet {
                        log::warn!(
                            "bucket {bucket_start} is missing one or more electricity registers; \
                             skipped from meter_electricity_5min aggregates"
                        );
                    }
                    None
                }
            }
        })
        .collect())
}

/// The bucket a gas reading closes. The meter captures gas every 5 minutes,
/// on the mark, but the timestamp it reports wobbles a few seconds either
/// side of it (seen in the raw data: 07:19:59, 07:25:08). Flooring would
/// then put two captures in one bucket and none in its neighbour -- so the
/// timestamp is rounded to the nearest mark instead. And a capture at mark M
/// is the register at the *end* of `[M - 5min, M)`: that's the bucket it
/// closes, not the one starting at M.
///
/// Electricity needs neither: its registers arrive every second, so the
/// last reading within a bucket already sits at that bucket's end.
fn gas_bucket_start(timestamp: i64) -> i64 {
    let mark = (timestamp + METER_BUCKET_SECONDS / 2).div_euclid(METER_BUCKET_SECONDS) * METER_BUCKET_SECONDS;
    mark - METER_BUCKET_SECONDS
}

fn gas_meter_buckets(conn: &Connection) -> Result<Vec<GasMeterBucket>> {
    let readings = read_series_sorted(conn, "G-import")?;
    // Rounding keeps the order: a later timestamp never rounds to an earlier mark.
    let by_bucket = readings.into_iter().map(|(timestamp, value)| (gas_bucket_start(timestamp), value)).collect();
    let mut buckets: Vec<(i64, i64)> = last_value_per_bucket(by_bucket, METER_BUCKET_SECONDS).into_iter().collect();
    buckets.sort_unstable_by_key(|(bucket_start, _)| *bucket_start);
    Ok(buckets.into_iter().map(|(bucket_start, import_dm3)| GasMeterBucket { bucket_start, import_dm3 }).collect())
}

fn compute_buckets(raw_conn: &Connection, quiet: bool) -> Result<DayFileBuckets> {
    let net = net_series_sorted(raw_conn, "P-import", "P-export", quiet)?;
    let meter_electricity_5min = electricity_meter_buckets(raw_conn, quiet)?;
    let mut meter_gas_5min = gas_meter_buckets(raw_conn)?;
    drop_misdated_gas(&mut meter_gas_5min, &meter_electricity_5min, quiet);
    Ok(DayFileBuckets { power_1min: bucket_power(&net, SECONDS_PER_MINUTE), meter_electricity_5min, meter_gas_5min })
}

pub fn open_aggregates_db(path: &Path) -> Result<Connection> {
    let conn = Connection::open(path)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS power_1min (
            bucket_start INTEGER NOT NULL PRIMARY KEY,
            min_w INTEGER NOT NULL,
            avg_w INTEGER NOT NULL,
            max_w INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS power_1day (
            bucket_start INTEGER NOT NULL PRIMARY KEY,
            min_w INTEGER NOT NULL,
            avg_w INTEGER NOT NULL,
            max_w INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS meter_electricity_5min (
            bucket_start INTEGER NOT NULL PRIMARY KEY,
            import_t1_wh INTEGER NOT NULL,
            export_t1_wh INTEGER NOT NULL,
            import_t2_wh INTEGER NOT NULL,
            export_t2_wh INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS meter_gas_5min (
            bucket_start INTEGER NOT NULL PRIMARY KEY,
            import_dm3 INTEGER NOT NULL
        );",
    )?;
    Ok(conn)
}

/// Gas readings carry their own timestamp (see `db.rs`), which lags behind the
/// telegram's: the meter captures gas every 5 minutes, and every telegram in
/// between repeats the last capture. So a day-file's first telegrams still
/// carry the 23:55 capture of the day before, closing the 23:50 bucket (see
/// `gas_bucket_start`) -- 10 minutes before the file's first telegram. 15
/// minutes covers that, plus one missed capture.
const GAS_LAG_TOLERANCE_SECONDS: i64 = 15 * SECONDS_PER_MINUTE;

/// Drops gas buckets that don't fit the time of the file's telegrams, taken
/// from its electricity buckets. Such a timestamp is an anomaly, and storing
/// it could give a chart a baseline from the wrong time.
fn drop_misdated_gas(gas: &mut Vec<GasMeterBucket>, electricity: &[ElectricityMeterBucket], quiet: bool) {
    let (Some(first), Some(last)) = (electricity.first(), electricity.last()) else {
        if !quiet && !gas.is_empty() {
            log::warn!("{} gas buckets without any electricity to date them by; dropped", gas.len());
        }
        gas.clear();
        return;
    };
    let expected = first.bucket_start - GAS_LAG_TOLERANCE_SECONDS..=last.bucket_start;
    gas.retain(|bucket| {
        let fits = expected.contains(&bucket.bucket_start);
        if !fits && !quiet {
            log::warn!(
                "meter_gas_5min bucket {} doesn't fit the telegrams, which run from {} to {}; dropped",
                bucket.bucket_start,
                first.bucket_start,
                last.bucket_start + METER_BUCKET_SECONDS
            );
        }
        fits
    });
}

/// Aggregates one raw day-file, in a single transaction. It makes no
/// difference which stretch of time the file covers: every bucket it fills
/// replaces the stored one, and then every day at the meter that its minutes
/// fall in is rebuilt.
///
/// Running it again gives the same result. Nothing has to be deleted first,
/// because readings are only ever added to a day-file, so a bucket that was
/// filled before is filled again.
///
/// Two files can hold the same gas capture, at the end of one and the start of
/// the next. It gives both the same value, so their order doesn't matter.
///
/// `quiet` suppresses the warnings about anomalies in the readings, not the
/// way they are handled. Today's file is processed again every hour, so
/// anything anomalous in it -- real or just a symptom of the day being
/// incomplete -- would otherwise get logged on every one of those runs. Pass
/// `false` for a day's last run, right before it gets archived: that way every
/// real anomaly still surfaces exactly once.
pub fn store_day_file(aggregates_conn: &mut Connection, raw_conn: &Connection, quiet: bool) -> Result<()> {
    let buckets = compute_buckets(raw_conn, quiet)?;
    let tx = aggregates_conn.transaction()?;
    write_buckets(&tx, &buckets)?;
    rebuild_power_days(&tx, buckets.power_1min.iter().map(|bucket| bucket.bucket_start))?;
    tx.commit()
}

fn write_buckets(tx: &Transaction, buckets: &DayFileBuckets) -> Result<()> {
    let mut power_stmt =
        tx.prepare("INSERT OR REPLACE INTO power_1min (bucket_start, min_w, avg_w, max_w) VALUES (?1, ?2, ?3, ?4)")?;
    for bucket in &buckets.power_1min {
        power_stmt.execute((bucket.bucket_start, bucket.min_w, bucket.avg_w, bucket.max_w))?;
    }

    let mut electricity_stmt = tx.prepare(
        "INSERT OR REPLACE INTO meter_electricity_5min \
         (bucket_start, import_t1_wh, export_t1_wh, import_t2_wh, export_t2_wh) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    for bucket in &buckets.meter_electricity_5min {
        electricity_stmt.execute((
            bucket.bucket_start,
            bucket.import_t1_wh,
            bucket.export_t1_wh,
            bucket.import_t2_wh,
            bucket.export_t2_wh,
        ))?;
    }

    let mut gas_stmt =
        tx.prepare("INSERT OR REPLACE INTO meter_gas_5min (bucket_start, import_dm3) VALUES (?1, ?2)")?;
    for bucket in &buckets.meter_gas_5min {
        gas_stmt.execute((bucket.bucket_start, bucket.import_dm3))?;
    }
    Ok(())
}

/// Rebuilds `power_1day` for the days at the meter that these minutes fall
/// in, from all of `power_1min`. `minutes` are the starts of stored buckets,
/// in ascending order.
pub fn rebuild_power_days(tx: &Transaction, minutes: impl Iterator<Item = i64>) -> Result<()> {
    let calendar = Calendar::of_meter();
    let mut days: Vec<NaiveDate> = minutes.map(|minute| calendar.date_of(minute)).collect();
    days.dedup();

    // Every minute counts equally, however many telegrams it has.
    let mut stmt = tx.prepare(
        "INSERT OR REPLACE INTO power_1day (bucket_start, min_w, avg_w, max_w)
         SELECT ?1, MIN(min_w), CAST(ROUND(AVG(avg_w)) AS INTEGER), MAX(max_w)
         FROM power_1min WHERE bucket_start >= ?1 AND bucket_start < ?2",
    )?;
    for day in days {
        stmt.execute((calendar.day_start(day), calendar.day_start(day + Days::new(1))))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::{env, fs, process};

    /// A per-test, per-process database path with any leftover from an
    /// earlier aborted run already removed -- so each test starts empty.
    fn fresh_db_path(name: &str) -> PathBuf {
        let path = env::temp_dir().join(format!("p1-aggregate-{name}-test-{}.sqlite3", process::id()));
        let _ = fs::remove_file(&path);
        path
    }

    #[test]
    fn buckets_min_avg_max_per_window() {
        let series = vec![(0, 10), (10, 20), (30, 30), (60, 100), (90, 200)];
        let buckets = bucket_power(&series, 60);

        assert_eq!(buckets.len(), 2);
        assert_eq!(buckets[0].bucket_start, 0);
        assert_eq!(buckets[0].min_w, 10);
        assert_eq!(buckets[0].max_w, 30);
        assert_eq!(buckets[0].avg_w, (10 + 20 + 30) / 3);
        assert_eq!(buckets[1].bucket_start, 60);
        assert_eq!(buckets[1].min_w, 100);
        assert_eq!(buckets[1].max_w, 200);
        assert_eq!(buckets[1].avg_w, (100 + 200) / 2);
    }

    #[test]
    fn negative_timestamps_bucket_correctly_via_div_euclid() {
        // -1 belongs to the bucket starting at -60, not 0: div_euclid
        // floors toward negative infinity, matching how day-bucketing
        // already works elsewhere in this project.
        let series = vec![(-1, 5)];
        let buckets = bucket_power(&series, 60);
        assert_eq!(buckets[0].bucket_start, -60);
    }

    #[test]
    fn empty_series_produces_no_buckets() {
        assert!(bucket_power(&[], 60).is_empty());
    }

    #[test]
    fn schema_creates_all_four_tables() {
        let path = fresh_db_path("schema");

        let conn = open_aggregates_db(&path).unwrap();
        for table in ["power_1min", "power_1day", "meter_electricity_5min", "meter_gas_5min"] {
            let count: i64 = conn
                .query_row("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name = ?1", [table], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(count, 1, "expected table {table} to exist");
        }
        drop(conn);
        fs::remove_file(&path).unwrap();
    }

    fn at(rfc3339: &str) -> i64 {
        chrono::DateTime::parse_from_rfc3339(rfc3339).unwrap().timestamp()
    }

    /// A raw day-file with one telegram per minute in `[start, end)`. `net_w`
    /// gives its import power, and the registers count the minutes. Gas is
    /// captured on every 5-minute mark and repeated until the next one.
    fn day_file(start: i64, end: i64, net_w: impl Fn(i64) -> i64) -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE readings (type TEXT NOT NULL, timestamp INTEGER NOT NULL, value INTEGER NOT NULL);",
        )
        .unwrap();
        let mut insert = conn.prepare("INSERT INTO readings (type, timestamp, value) VALUES (?1, ?2, ?3)").unwrap();
        for timestamp in (start..end).step_by(60) {
            insert.execute(("P-import", timestamp, net_w(timestamp))).unwrap();
            insert.execute(("P-export", timestamp, 0)).unwrap();
            for register in ["E-import-T1", "E-export-T1", "E-import-T2", "E-export-T2"] {
                insert.execute((register, timestamp, timestamp / 60)).unwrap();
            }
            // Taken a few seconds after the mark, so the telegram on the mark
            // still has the previous one.
            let capture = (timestamp - 5).div_euclid(METER_BUCKET_SECONDS) * METER_BUCKET_SECONDS + 5;
            insert.execute(("G-import", capture, capture / 60)).unwrap();
        }
        drop(insert);
        conn
    }

    fn empty_aggregates() -> Connection {
        open_aggregates_db(Path::new(":memory:")).unwrap()
    }

    /// Every row of a table, as text.
    fn rows(conn: &Connection, table: &str) -> Vec<String> {
        let mut stmt = conn.prepare(&format!("SELECT * FROM {table} ORDER BY 1")).unwrap();
        let columns = stmt.column_count();
        stmt.query_map([], |row| (0..columns).map(|i| row.get::<_, i64>(i)).collect::<Result<Vec<_>>>())
            .unwrap()
            .map(|row| format!("{:?}", row.unwrap()))
            .collect()
    }

    fn all_rows(conn: &Connection) -> [Vec<String>; 4] {
        ["power_1min", "power_1day", "meter_electricity_5min", "meter_gas_5min"].map(|table| rows(conn, table))
    }

    #[test]
    fn storing_a_day_file_again_changes_nothing() {
        let start = at("2026-12-10T00:00:00+01:00");
        let file = day_file(start, start + 86_400, |t| t % 977);
        let mut conn = empty_aggregates();

        store_day_file(&mut conn, &file, false).unwrap();
        let once = all_rows(&conn);
        store_day_file(&mut conn, &file, false).unwrap();
        assert_eq!(all_rows(&conn), once);
    }

    #[test]
    fn a_day_is_built_from_its_minutes_between_two_midnights_at_the_meter() {
        let (start, end) = (at("2026-07-16T00:00:00+02:00"), at("2026-07-17T00:00:00+02:00"));
        // 820 W in the first and last minute of the day, 9999 W around it.
        let net_w = |t: i64| match t {
            t if t < start || t >= end => 9_999,
            t if t == start || t == end - 60 => 820,
            _ => 100,
        };
        let mut conn = empty_aggregates();
        store_day_file(&mut conn, &day_file(start - 7_200, end + 7_200, net_w), false).unwrap();

        // 100 W, plus 2 of the 1440 minutes at 720 W more.
        assert_eq!(rows(&conn, "power_1day")[1], format!("[{start}, 100, 101, 820]"));
    }

    #[test]
    fn a_gas_capture_with_an_impossible_time_is_dropped() {
        let start = at("2026-12-10T00:00:00+01:00");
        let file = day_file(start, start + 3_600, |_| 100);
        let mut conn = empty_aggregates();
        store_day_file(&mut conn, &file, false).unwrap();
        let expected = rows(&conn, "meter_gas_5min");
        assert_eq!(expected.len(), 13, "one bucket from before the file, then one per 5 minutes");

        for misdated in [at("2000-01-01T00:00:00+01:00"), start - 86_400, start + 86_400] {
            file.execute("INSERT INTO readings (type, timestamp, value) VALUES ('G-import', ?1, 7)", [misdated])
                .unwrap();
        }
        store_day_file(&mut conn, &file, false).unwrap();
        assert_eq!(rows(&conn, "meter_gas_5min"), expected);
    }

    #[test]
    fn electricity_meter_buckets_holds_the_four_registers() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE readings (type TEXT NOT NULL, timestamp INTEGER NOT NULL, value INTEGER NOT NULL);",
        )
        .unwrap();
        let insert = |kind: &str, timestamp: i64, value: i64| {
            conn.execute("INSERT INTO readings (type, timestamp, value) VALUES (?1, ?2, ?3)", (kind, timestamp, value))
                .unwrap();
        };

        insert("E-import-T1", 0, 100);
        insert("E-export-T1", 0, 10);
        insert("E-import-T2", 0, 200);
        insert("E-export-T2", 0, 20);

        let buckets = electricity_meter_buckets(&conn, false).unwrap();

        assert_eq!(buckets.len(), 1);
        assert_eq!(buckets[0].bucket_start, 0);
        assert_eq!(buckets[0].import_t1_wh, 100);
        assert_eq!(buckets[0].export_t1_wh, 10);
        assert_eq!(buckets[0].import_t2_wh, 200);
        assert_eq!(buckets[0].export_t2_wh, 20);
    }

    #[test]
    fn electricity_meter_buckets_skips_a_bucket_that_misses_a_register() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE readings (type TEXT NOT NULL, timestamp INTEGER NOT NULL, value INTEGER NOT NULL);",
        )
        .unwrap();
        let insert = |kind: &str, timestamp: i64, value: i64| {
            conn.execute("INSERT INTO readings (type, timestamp, value) VALUES (?1, ?2, ?3)", (kind, timestamp, value))
                .unwrap();
        };

        // Bucket 0: all four registers.
        insert("E-import-T1", 0, 100);
        insert("E-export-T1", 0, 10);
        insert("E-import-T2", 0, 200);
        insert("E-export-T2", 0, 20);

        // Next bucket: without E-export-T2 the whole bucket must be skipped,
        // not just T2's half of it.
        insert("E-import-T1", METER_BUCKET_SECONDS, 101);
        insert("E-export-T1", METER_BUCKET_SECONDS, 11);
        insert("E-import-T2", METER_BUCKET_SECONDS, 201);

        let buckets = electricity_meter_buckets(&conn, false).unwrap();

        assert_eq!(buckets.len(), 1, "the bucket without E-export-T2 must be skipped");
        assert_eq!(buckets[0].bucket_start, 0);
    }

    #[test]
    fn quiet_only_suppresses_logging_never_changes_the_computed_data() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE readings (type TEXT NOT NULL, timestamp INTEGER NOT NULL, value INTEGER NOT NULL);",
        )
        .unwrap();
        let insert = |kind: &str, timestamp: i64, value: i64| {
            conn.execute("INSERT INTO readings (type, timestamp, value) VALUES (?1, ?2, ?3)", (kind, timestamp, value))
                .unwrap();
        };

        // A P-import with no matching P-export -- the exact anomaly whose
        // *logging* quiet is meant to suppress. The resulting net series
        // must be identical either way; only whether it warns should differ.
        insert("P-import", 0, 100);
        insert("P-export", 0, 0);
        insert("P-import", 60, 200); // orphan: no matching P-export at 60

        let loud = net_series_sorted(&conn, "P-import", "P-export", false).unwrap();
        let quiet = net_series_sorted(&conn, "P-import", "P-export", true).unwrap();
        assert_eq!(loud, quiet);
        assert_eq!(loud, vec![(0, 100)], "the orphaned P-import must still be skipped, quiet or not");
    }

    #[test]
    fn electricity_meter_buckets_keeps_the_last_reading_per_five_minutes() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE readings (type TEXT NOT NULL, timestamp INTEGER NOT NULL, value INTEGER NOT NULL);",
        )
        .unwrap();
        let insert = |kind: &str, timestamp: i64, value: i64| {
            conn.execute("INSERT INTO readings (type, timestamp, value) VALUES (?1, ?2, ?3)", (kind, timestamp, value))
                .unwrap();
        };
        // The last import and export of a bucket needn't share a timestamp.
        insert("E-import-T1", 298, 104);
        for (timestamp, import_t1) in [(0, 100), (297, 103), (300, 106), (599, 110)] {
            insert("E-import-T1", timestamp, import_t1);
            insert("E-export-T1", timestamp, 0);
            insert("E-import-T2", timestamp, 0);
            insert("E-export-T2", timestamp, 0);
        }

        let buckets = electricity_meter_buckets(&conn, false).unwrap();

        let starts_and_values: Vec<(i64, i64)> = buckets.iter().map(|b| (b.bucket_start, b.import_t1_wh)).collect();
        assert_eq!(starts_and_values, vec![(0, 104), (300, 110)]);
    }

    #[test]
    fn gas_bucket_start_rounds_to_the_nearest_mark_and_closes_the_bucket_before_it() {
        let mark = 7 * 3_600 + 20 * 60; // 07:20
        assert_eq!(gas_bucket_start(mark), mark - METER_BUCKET_SECONDS, "exactly on the mark");
        assert_eq!(gas_bucket_start(mark - 1), mark - METER_BUCKET_SECONDS, "07:19:59 is still the 07:20 capture");
        assert_eq!(gas_bucket_start(mark + 8), mark - METER_BUCKET_SECONDS, "07:20:08 too");
        assert_eq!(gas_bucket_start(mark + METER_BUCKET_SECONDS + 8), mark, "07:25:08 closes 07:20-07:25");
    }

    #[test]
    fn gas_meter_buckets_gives_one_bucket_per_capture_despite_timestamp_jitter() {
        // Real pattern from the raw data: captures labelled a few seconds
        // either side of their 5-minute mark, each repeated by every
        // telegram until the next one. Flooring would put the 07:19:59
        // capture in the 07:15 bucket next to the 07:15:03 one, and leave
        // 07:20 empty.
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE readings (type TEXT NOT NULL, timestamp INTEGER NOT NULL, value INTEGER NOT NULL);",
        )
        .unwrap();
        let at = |minutes: i64, seconds: i64| 7 * 3_600 + minutes * 60 + seconds;
        for (timestamp, dm3) in
            [(at(15, 3), 1000), (at(15, 3), 1000), (at(19, 59), 1010), (at(25, 8), 1013), (at(25, 8), 1013)]
        {
            conn.execute("INSERT INTO readings (type, timestamp, value) VALUES ('G-import', ?1, ?2)", (timestamp, dm3))
                .unwrap();
        }

        let buckets: Vec<(i64, i64)> =
            gas_meter_buckets(&conn).unwrap().iter().map(|b| (b.bucket_start, b.import_dm3)).collect();

        assert_eq!(buckets, vec![(at(10, 0), 1000), (at(15, 0), 1010), (at(20, 0), 1013)]);
    }

    #[test]
    fn dedup_last_per_timestamp_keeps_only_the_final_value_per_duplicate() {
        let series = vec![(0, 1), (5, 10), (5, 20), (5, 30), (6, 100)];
        assert_eq!(dedup_last_per_timestamp(series), vec![(0, 1), (5, 30), (6, 100)]);
    }

    #[test]
    fn net_series_sorted_handles_a_duplicate_timestamp_without_warning_worthy_mismatch() {
        // Reproduces a real production case: telegram timing jitter landed
        // two readings on the same labelled second (1784183542) -- import
        // duplicated with the same value, export duplicated with two
        // *different* values, exactly like the raw data behind the original
        // "no matching P-export" warnings. Before dedup_last_per_timestamp,
        // the second (duplicate) import row found the export HashMap
        // already drained by the first one and warned; after, both sides
        // collapse to their last value before pairing, so this nets
        // cleanly with no mismatch at all.
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE readings (type TEXT NOT NULL, timestamp INTEGER NOT NULL, value INTEGER NOT NULL);",
        )
        .unwrap();
        let insert = |kind: &str, timestamp: i64, value: i64| {
            conn.execute("INSERT INTO readings (type, timestamp, value) VALUES (?1, ?2, ?3)", (kind, timestamp, value))
                .unwrap();
        };

        insert("P-import", 1, 0);
        insert("P-export", 1, 135);
        insert("P-import", 2, 0);
        insert("P-import", 2, 0); // duplicate telegram, same value
        insert("P-export", 2, 135);
        insert("P-export", 2, 133); // duplicate telegram, different value -- last one should win
        insert("P-import", 4, 0);
        insert("P-export", 4, 136);

        let net = net_series_sorted(&conn, "P-import", "P-export", false).unwrap();
        assert_eq!(
            net,
            vec![(1, -135), (2, -133), (4, -136)],
            "timestamp 2 should net using the last export value, once"
        );
    }
}
