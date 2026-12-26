use crate::period::{MeterResolution, Resolution};
use chrono::NaiveDate;
use p1_logger::aggregate::{ElectricityMeterBucket, GasMeterBucket, PowerBucket};
use rusqlite::{Connection, OpenFlags, OptionalExtension, Row};
use serde::Serialize;
use std::path::Path;

const SECONDS_PER_HOUR: i64 = 3600;

/// A cumulative meter register's buckets for `[start, end)`, plus the
/// register at `start` itself: the last 5-minute bucket before `start`. Each
/// bucket holds the register's last reading *within* it, so that one's value
/// is the only correct baseline for "usage within this range". Diffing
/// against the range's own first bucket instead would silently drop the
/// first bucket's usage. It is however old it has to be: after a gap the
/// usage lands in the first bucket that has data, also when the gap crosses
/// `start`. `None` only if nothing was recorded before `start`.
pub struct MeterSeries<B> {
    pub baseline: Option<B>,
    pub buckets: Vec<B>,
}

/// Opens a fresh, short-lived read-only connection to `aggregates.sqlite3`.
/// `Ok(None)` only if the file definitely doesn't exist yet -- see
/// `main.rs`'s doc comment: that's a normal startup-ordering state, not an
/// error, so every query function here treats it as "no data yet" (empty
/// result). Any other open failure (permissions, a corrupt header, ...) is a
/// real error and propagates, so the HTTP layer logs it and answers 500
/// instead of quietly serving empty charts.
fn open_read_only(path: &Path) -> rusqlite::Result<Option<Connection>> {
    match Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY) {
        Ok(conn) => Ok(Some(conn)),
        Err(_) if matches!(path.try_exists(), Ok(false)) => Ok(None),
        Err(err) => Err(err),
    }
}

/// `resolution` picks the table, never a caller-supplied string -- avoids
/// building SQL from anything that traces back to the query string.
pub fn power(path: &Path, resolution: Resolution, start: i64, end: i64) -> rusqlite::Result<Vec<PowerBucket>> {
    let Some(conn) = open_read_only(path)? else {
        return Ok(Vec::new());
    };
    let table = match resolution {
        Resolution::Minute => "power_1min",
        Resolution::Day => "power_1day",
    };
    let mut stmt = conn.prepare(&format!(
        "SELECT bucket_start, min_w, avg_w, max_w FROM {table} WHERE bucket_start >= ?1 AND bucket_start < ?2 ORDER BY bucket_start"
    ))?;
    stmt.query_map((start, end), |row| {
        Ok(PowerBucket { bucket_start: row.get(0)?, min_w: row.get(1)?, avg_w: row.get(2)?, max_w: row.get(3)? })
    })?
    .collect()
}

/// Shared by `electricity` and `gas`, which differ only in table, value
/// columns and how a row maps to a bucket. `table`/`columns` are this
/// module's own constants, never input -- the one reason building the SQL by
/// format! is fine here. `from_row` gets the bucket's start (aligned to
/// `resolution`) and the row, whose value columns start at index 1.
fn meter_series<B>(
    path: &Path,
    table: &str,
    columns: &str,
    resolution: MeterResolution,
    start: i64,
    end: i64,
    from_row: impl Fn(i64, &Row) -> rusqlite::Result<B>,
) -> rusqlite::Result<MeterSeries<B>> {
    let Some(conn) = open_read_only(path)? else {
        return Ok(MeterSeries { baseline: None, buckets: Vec::new() });
    };
    let buckets_sql = match resolution {
        MeterResolution::FiveMinutes => {
            format!(
                "SELECT bucket_start, {columns} FROM {table} WHERE bucket_start >= ?1 AND bucket_start < ?2 ORDER BY bucket_start"
            )
        }
        // An hour's register is that of its last 5-minute bucket: with a
        // single max() in the query, SQLite takes the other (bare) columns
        // from the row max() picked.
        MeterResolution::Hour => {
            format!(
                "SELECT max(bucket_start), {columns} FROM {table} WHERE bucket_start >= ?1 AND bucket_start < ?2 \
             GROUP BY bucket_start / {SECONDS_PER_HOUR} ORDER BY 1"
            )
        }
    };
    let bucket_seconds = resolution.seconds();
    let buckets = conn
        .prepare(&buckets_sql)?
        .query_map((start, end), |row| {
            let last_bucket_start: i64 = row.get(0)?;
            from_row(last_bucket_start.div_euclid(bucket_seconds) * bucket_seconds, row)
        })?
        .collect::<rusqlite::Result<_>>()?;
    let baseline = conn
        .query_row(
            &format!(
                "SELECT bucket_start, {columns} FROM {table} WHERE bucket_start < ?1 \
                 ORDER BY bucket_start DESC LIMIT 1"
            ),
            [start],
            |row| from_row(row.get(0)?, row),
        )
        .optional()?;
    Ok(MeterSeries { baseline, buckets })
}

pub fn electricity(
    path: &Path,
    resolution: MeterResolution,
    start: i64,
    end: i64,
) -> rusqlite::Result<MeterSeries<ElectricityMeterBucket>> {
    let columns = "import_t1_wh, export_t1_wh, import_t2_wh, export_t2_wh";
    meter_series(path, "meter_electricity_5min", columns, resolution, start, end, |bucket_start, row| {
        Ok(ElectricityMeterBucket {
            bucket_start,
            import_t1_wh: row.get(1)?,
            export_t1_wh: row.get(2)?,
            import_t2_wh: row.get(3)?,
            export_t2_wh: row.get(4)?,
        })
    })
}

pub fn gas(
    path: &Path,
    resolution: MeterResolution,
    start: i64,
    end: i64,
) -> rusqlite::Result<MeterSeries<GasMeterBucket>> {
    meter_series(path, "meter_gas_5min", "import_dm3", resolution, start, end, |bucket_start, row| {
        Ok(GasMeterBucket { bucket_start, import_dm3: row.get(1)? })
    })
}

/// Live snapshot for the "Tellerstanden" widget -- reads straight from
/// today's raw day-file (`p1-logger`'s own `readings` table), not the
/// aggregates. `power_w` is the one field that's netted (import minus
/// export) -- everything else is the raw register value exactly as it'd
/// read on the physical meter, since that's literally what this widget is
/// for: the actual tellerstanden, not a computed net. Every field is `None`
/// independently: the day-file might not exist yet (just after a
/// UTC-midnight rollover, before the first telegram lands), or a given
/// `type` might simply have no rows yet even though others do. Serialized
/// as-is for `/api/current` -- its fields already are the JSON contract.
#[derive(Serialize)]
pub struct CurrentReadings {
    /// The freshest timestamp actually used below, across whichever fields
    /// had data -- lets the frontend show "bijgewerkt Xs geleden" or grey
    /// out a stale reading, without the server having its own opinion on
    /// what counts as stale.
    pub at: Option<i64>,
    pub power_w: Option<i64>,
    pub import_t1_wh: Option<i64>,
    pub export_t1_wh: Option<i64>,
    pub import_t2_wh: Option<i64>,
    pub export_t2_wh: Option<i64>,
    pub gas_dm3: Option<i64>,
}

fn latest(conn: &Connection, kind: &str) -> rusqlite::Result<Option<(i64, i64)>> {
    conn.query_row(
        "SELECT timestamp, value FROM readings WHERE type = ?1 ORDER BY timestamp DESC LIMIT 1",
        [kind],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .optional()
}

fn net(import: Option<(i64, i64)>, export: Option<(i64, i64)>) -> Option<i64> {
    match (import, export) {
        (Some((_, imp)), Some((_, exp))) => Some(imp - exp),
        _ => None,
    }
}

pub fn current(data_dir: &Path, today: NaiveDate) -> rusqlite::Result<CurrentReadings> {
    let path = p1_logger::db::day_file_path(data_dir, today);

    let Some(conn) = open_read_only(&path)? else {
        return Ok(CurrentReadings {
            at: None,
            power_w: None,
            import_t1_wh: None,
            export_t1_wh: None,
            import_t2_wh: None,
            export_t2_wh: None,
            gas_dm3: None,
        });
    };

    let p_import = latest(&conn, "P-import")?;
    let p_export = latest(&conn, "P-export")?;
    let e_import_t1 = latest(&conn, "E-import-T1")?;
    let e_export_t1 = latest(&conn, "E-export-T1")?;
    let e_import_t2 = latest(&conn, "E-import-T2")?;
    let e_export_t2 = latest(&conn, "E-export-T2")?;
    let g_import = latest(&conn, "G-import")?;

    let at = [p_import, p_export, e_import_t1, e_export_t1, e_import_t2, e_export_t2, g_import]
        .into_iter()
        .flatten()
        .map(|(timestamp, _)| timestamp)
        .max();

    Ok(CurrentReadings {
        at,
        power_w: net(p_import, p_export),
        import_t1_wh: e_import_t1.map(|(_, value)| value),
        export_t1_wh: e_export_t1.map(|(_, value)| value),
        import_t2_wh: e_import_t2.map(|(_, value)| value),
        export_t2_wh: e_export_t2.map(|(_, value)| value),
        gas_dm3: g_import.map(|(_, value)| value),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{env, fs, process};

    /// An aggregates database (real schema, via p1-aggregate's own opener)
    /// holding gas buckets 13:00..14:55 of day 0 at 5-minute steps, the
    /// register counting up by one per bucket.
    fn gas_db(name: &str) -> std::path::PathBuf {
        let path = env::temp_dir().join(format!("p1-web-{name}-test-{}.sqlite3", process::id()));
        let _ = fs::remove_file(&path);
        let conn = p1_logger::aggregate::open_aggregates_db(&path).unwrap();
        for i in 0..24 {
            conn.execute(
                "INSERT INTO meter_gas_5min (bucket_start, import_dm3) VALUES (?1, ?2)",
                (13 * 3600 + i * 300, 100 + i),
            )
            .unwrap();
        }
        path
    }

    fn starts_and_values(series: &MeterSeries<GasMeterBucket>) -> Vec<(i64, i64)> {
        series.buckets.iter().map(|b| (b.bucket_start, b.import_dm3)).collect()
    }

    #[test]
    fn hourly_takes_each_hours_last_five_minute_bucket() {
        let path = gas_db("hourly");
        let series = gas(&path, MeterResolution::Hour, 13 * 3600, 15 * 3600).unwrap();
        assert_eq!(starts_and_values(&series), vec![(13 * 3600, 111), (14 * 3600, 123)]);
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn five_minutes_returns_every_bucket() {
        let path = gas_db("five-minutes");
        let series = gas(&path, MeterResolution::FiveMinutes, 14 * 3600, 15 * 3600).unwrap();
        assert_eq!(series.buckets.len(), 12);
        assert_eq!(starts_and_values(&series)[0], (14 * 3600, 112));
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn baseline_is_the_last_bucket_before_start_at_any_resolution() {
        let path = gas_db("baseline");
        for resolution in [MeterResolution::FiveMinutes, MeterResolution::Hour] {
            let series = gas(&path, resolution, 14 * 3600, 15 * 3600).unwrap();
            let baseline = series.baseline.expect("13:55 bucket exists");
            assert_eq!((baseline.bucket_start, baseline.import_dm3), (13 * 3600 + 55 * 60, 111));
        }
        let series = gas(&path, MeterResolution::Hour, 13 * 3600, 15 * 3600).unwrap();
        assert!(series.baseline.is_none(), "nothing recorded before 13:00");
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn baseline_bridges_a_gap_before_start() {
        let path = gas_db("baseline-gap");
        const SECONDS_PER_DAY: i64 = 24 * SECONDS_PER_HOUR;
        let two_days_later = 2 * SECONDS_PER_DAY;
        let series = gas(&path, MeterResolution::Hour, two_days_later, two_days_later + SECONDS_PER_DAY).unwrap();
        let baseline = series.baseline.expect("14:55 bucket of day 0 exists");
        assert_eq!((baseline.bucket_start, baseline.import_dm3), (14 * 3600 + 55 * 60, 123));
        fs::remove_file(&path).unwrap();
    }
}
