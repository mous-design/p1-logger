//! Upgrades `aggregates.sqlite3` files written by older releases.

use crate::aggregate::{self, ElectricityMeterBucket};
use crate::db;
use rusqlite::{Connection, OptionalExtension, Result, Transaction};
use std::path::Path;

const SECONDS_PER_HOUR: i64 = 3_600;
const SECONDS_PER_DAY: i64 = 86_400;

/// Up to 0.2.0 the meter registers were stored per hour, in
/// `meter_electricity` and `meter_gas`. Brings that history into the 5-minute
/// tables, with the most detail still available, and drops the old tables:
///
/// 1. Days whose raw day-file is still in `processed_dir` are aggregated
///    again, at full detail.
/// 2. The hours that are left are converted, one bucket per hour.
///
/// Call it after the current day-files are aggregated: `estimate_registers`
/// needs newer registers to count back from. Safe to interrupt, since every
/// run only picks up the hours that aren't in the 5-minute tables yet.
pub fn move_hourly_meter_tables(conn: &mut Connection, processed_dir: &Path) -> Result<()> {
    let has_electricity = table_exists(conn, "meter_electricity")?;
    let has_gas = table_exists(conn, "meter_gas")?;
    if !has_electricity && !has_gas {
        return Ok(());
    }

    let mut days = Vec::new();
    if has_electricity {
        days.extend(uncovered_days(conn, "meter_electricity")?);
    }
    if has_gas {
        days.extend(uncovered_days(conn, "meter_gas")?);
    }
    days.sort_unstable();
    days.dedup();
    for day in days {
        aggregate_archived_day(conn, processed_dir, day);
    }

    let tx = conn.transaction()?;
    if has_electricity {
        convert_electricity(&tx)?;
        tx.execute_batch("DROP TABLE meter_electricity")?;
    }
    if has_gas {
        convert_gas(&tx)?;
        tx.execute_batch("DROP TABLE meter_gas")?;
    }
    tx.commit()
}

/// Selects the hours of an old table that its 5-minute table doesn't have.
/// `hourly` is always one of this module's own constants, never input -- the
/// one reason building the SQL by format! is fine here.
fn uncovered(hourly: &str) -> String {
    format!(
        "FROM {hourly} WHERE bucket_start / {SECONDS_PER_HOUR} NOT IN \
         (SELECT bucket_start / {SECONDS_PER_HOUR} FROM {hourly}_5min)"
    )
}

fn uncovered_days(conn: &Connection, hourly: &str) -> Result<Vec<i64>> {
    let sql = format!("SELECT DISTINCT bucket_start / {SECONDS_PER_DAY} {}", uncovered(hourly));
    conn.prepare(&sql)?.query_map([], |row| row.get(0))?.collect()
}

/// A day that can't be read is logged and left for the conversion: its hourly
/// values are still there, so one bad day-file must not block the upgrade.
fn aggregate_archived_day(conn: &mut Connection, processed_dir: &Path, day: i64) {
    let path = db::day_file_path(processed_dir, day);
    if !path.exists() {
        return;
    }
    let day_start = day * SECONDS_PER_DAY;
    // Quiet: this day's anomalies were already logged when it was archived.
    let result = Connection::open(&path)
        .and_then(|raw_conn| aggregate::compute_day(&raw_conn, true))
        .and_then(|data| aggregate::write_day(conn, day_start, day_start + SECONDS_PER_DAY, &data, true));
    match result {
        Ok(()) => log::info!("upgrade: aggregated {} again per 5 minutes", path.display()),
        Err(err) => log::error!("upgrade: failed to aggregate {}, using its hourly values: {err}", path.display()),
    }
}

/// An hourly value is the last reading of its hour, so it belongs in the
/// hour's last 5-minute bucket.
fn convert_electricity(tx: &Transaction) -> Result<()> {
    // 0.1.0 had no import and export registers, and 0.2.0 left them NULL for
    // the hours recorded before it.
    let has_registers =
        tx.prepare("SELECT 1 FROM pragma_table_info('meter_electricity') WHERE name = 'import_t1_wh'")?.exists([])?;
    let registers =
        if has_registers { "import_t1_wh, export_t1_wh, import_t2_wh, export_t2_wh" } else { "NULL, NULL, NULL, NULL" };
    // Newest first, so that each estimate can count back from the hour after it.
    let sql = format!(
        "SELECT bucket_start, net_t1_wh, net_t2_wh, {registers} {} ORDER BY bucket_start DESC",
        uncovered("meter_electricity")
    );

    let mut select = tx.prepare(&sql)?;
    let mut rows = select.query([])?;
    let (mut converted, mut estimated) = (0, 0);
    while let Some(row) = rows.next()? {
        let bucket_start = row.get::<_, i64>(0)? + 55 * 60;
        let (net_t1_wh, net_t2_wh) = (row.get(1)?, row.get(2)?);
        let bucket = match (row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?) {
            (Some(import_t1_wh), Some(export_t1_wh), Some(import_t2_wh), Some(export_t2_wh)) => {
                ElectricityMeterBucket {
                    bucket_start,
                    net_t1_wh,
                    net_t2_wh,
                    import_t1_wh,
                    export_t1_wh,
                    import_t2_wh,
                    export_t2_wh,
                }
            }
            _ => {
                estimated += 1;
                estimate_registers(bucket_start, net_t1_wh, net_t2_wh, next_bucket(tx, bucket_start)?)
            }
        };
        insert_electricity(tx, &bucket)?;
        converted += 1;
    }
    if converted > 0 {
        log::info!("upgrade: converted {converted} hours of electricity, one value per hour");
    }
    if estimated > 0 {
        log::warn!(
            "upgrade: {estimated} of those hours had no separate import and export registers; estimated them from \
             the net usage. Net values are exact, but the real import and export were higher"
        );
    }
    Ok(())
}

/// Fills in the import and export registers of an hour that only has net
/// values. Counts back from `next`, the first bucket after it: the net usage
/// in between is taken as all import if positive and all export if negative,
/// with 0 for the other. That keeps net exact and lets the registers run on
/// into the real ones without a jump, which would show up as usage.
///
/// Without a next bucket the same rule is applied to the net registers
/// themselves, as there is nothing they have to connect to.
fn estimate_registers(
    bucket_start: i64,
    net_t1_wh: i64,
    net_t2_wh: i64,
    next: Option<ElectricityMeterBucket>,
) -> ElectricityMeterBucket {
    let (import_t1_wh, export_t1_wh, import_t2_wh, export_t2_wh) = match next {
        Some(next) => {
            let used_t1 = next.net_t1_wh - net_t1_wh;
            let used_t2 = next.net_t2_wh - net_t2_wh;
            (
                next.import_t1_wh - used_t1.max(0),
                next.export_t1_wh - (-used_t1).max(0),
                next.import_t2_wh - used_t2.max(0),
                next.export_t2_wh - (-used_t2).max(0),
            )
        }
        None => (net_t1_wh.max(0), (-net_t1_wh).max(0), net_t2_wh.max(0), (-net_t2_wh).max(0)),
    };
    ElectricityMeterBucket {
        bucket_start,
        net_t1_wh,
        net_t2_wh,
        import_t1_wh,
        export_t1_wh,
        import_t2_wh,
        export_t2_wh,
    }
}

fn next_bucket(tx: &Transaction, bucket_start: i64) -> Result<Option<ElectricityMeterBucket>> {
    tx.prepare_cached(
        "SELECT bucket_start, net_t1_wh, net_t2_wh, import_t1_wh, export_t1_wh, import_t2_wh, export_t2_wh
         FROM meter_electricity_5min WHERE bucket_start > ?1 ORDER BY bucket_start LIMIT 1",
    )?
    .query_row([bucket_start], |row| {
        Ok(ElectricityMeterBucket {
            bucket_start: row.get(0)?,
            net_t1_wh: row.get(1)?,
            net_t2_wh: row.get(2)?,
            import_t1_wh: row.get(3)?,
            export_t1_wh: row.get(4)?,
            import_t2_wh: row.get(5)?,
            export_t2_wh: row.get(6)?,
        })
    })
    .optional()
}

fn insert_electricity(tx: &Transaction, bucket: &ElectricityMeterBucket) -> Result<()> {
    tx.prepare_cached(
        "INSERT INTO meter_electricity_5min
         (bucket_start, net_t1_wh, net_t2_wh, import_t1_wh, export_t1_wh, import_t2_wh, export_t2_wh)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?
    .execute((
        bucket.bucket_start,
        bucket.net_t1_wh,
        bucket.net_t2_wh,
        bucket.import_t1_wh,
        bucket.export_t1_wh,
        bucket.import_t2_wh,
        bucket.export_t2_wh,
    ))?;
    Ok(())
}

/// An hourly gas value is the last capture of its hour, taken at xx:55, which
/// closes the bucket that starts at xx:50.
fn convert_gas(tx: &Transaction) -> Result<()> {
    let converted = tx.execute(
        &format!(
            "INSERT INTO meter_gas_5min (bucket_start, import_dm3) SELECT bucket_start + 50 * 60, import_dm3 {}",
            uncovered("meter_gas")
        ),
        [],
    )?;
    if converted > 0 {
        log::info!("upgrade: converted {converted} hours of gas, one value per hour");
    }
    Ok(())
}

fn table_exists(conn: &Connection, table: &str) -> Result<bool> {
    conn.prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1")?.exists([table])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aggregate::open_aggregates_db;
    use crate::parser::{Record, Telegram};
    use std::path::PathBuf;

    const TABLES_0_2_0: &str = "
        CREATE TABLE meter_electricity (bucket_start INTEGER NOT NULL PRIMARY KEY,
            net_t1_wh INTEGER NOT NULL, net_t2_wh INTEGER NOT NULL,
            import_t1_wh INTEGER, export_t1_wh INTEGER, import_t2_wh INTEGER, export_t2_wh INTEGER);
        CREATE TABLE meter_gas (bucket_start INTEGER NOT NULL PRIMARY KEY, import_dm3 INTEGER NOT NULL);";

    /// An aggregates file in an empty directory, which also serves as
    /// `processed_dir`, with an older release's tables and rows added.
    fn old_database(label: &str, sql: &str) -> (PathBuf, Connection) {
        let dir = std::env::temp_dir().join(format!("p1-migration-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let conn = open_aggregates_db(&dir.join("aggregates.sqlite3")).unwrap();
        conn.execute_batch(sql).unwrap();
        (dir, conn)
    }

    /// Every row as (bucket_start, net T1, import T1, export T1).
    fn t1_rows(conn: &Connection) -> Vec<(i64, i64, i64, i64)> {
        conn.prepare(
            "SELECT bucket_start, net_t1_wh, import_t1_wh, export_t1_wh FROM meter_electricity_5min ORDER BY 1",
        )
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))
        .unwrap()
        .collect::<Result<_>>()
        .unwrap()
    }

    fn gas_rows(conn: &Connection) -> Vec<(i64, i64)> {
        conn.prepare("SELECT bucket_start, import_dm3 FROM meter_gas_5min ORDER BY 1")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_>>()
            .unwrap()
    }

    fn assert_old_tables_gone(conn: &Connection) {
        assert!(!table_exists(conn, "meter_electricity").unwrap() && !table_exists(conn, "meter_gas").unwrap());
    }

    #[test]
    fn converts_complete_hours_as_they_are() {
        let (dir, mut conn) = old_database(
            "complete",
            &format!(
                "{TABLES_0_2_0}
                 INSERT INTO meter_electricity VALUES (0, 10, 20, 11, 1, 22, 2), (3600, 30, 40, 31, 1, 42, 2);
                 INSERT INTO meter_gas VALUES (0, 100), (3600, 200);"
            ),
        );

        move_hourly_meter_tables(&mut conn, &dir).unwrap();
        assert_eq!(t1_rows(&conn), vec![(3_300, 10, 11, 1), (6_900, 30, 31, 1)]);
        assert_eq!(gas_rows(&conn), vec![(3_000, 100), (6_600, 200)]);
        assert_old_tables_gone(&conn);

        move_hourly_meter_tables(&mut conn, &dir).expect("nothing left to do on the next run");
        assert_eq!(t1_rows(&conn).len(), 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn leaves_hours_that_already_have_5_minute_detail_alone() {
        let (dir, mut conn) = old_database(
            "covered",
            &format!(
                "{TABLES_0_2_0}
                 INSERT INTO meter_gas VALUES (0, 100), (3600, 200);
                 INSERT INTO meter_gas_5min VALUES (3900, 150), (6900, 201);"
            ),
        );

        move_hourly_meter_tables(&mut conn, &dir).unwrap();
        assert_eq!(gas_rows(&conn), vec![(3_000, 100), (3_900, 150), (6_900, 201)]);
        assert_old_tables_gone(&conn);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn estimates_missing_registers_back_from_the_first_real_ones() {
        // Net T1 goes 100 -> 130 (+30: import) -> 110 (-20: export) -> 115 (+5: import).
        let (dir, mut conn) = old_database(
            "estimate",
            &format!(
                "{TABLES_0_2_0}
                 INSERT INTO meter_electricity (bucket_start, net_t1_wh, net_t2_wh) VALUES (0, 100, 0), (3600, 130, 0), (7200, 110, 0);
                 INSERT INTO meter_electricity_5min VALUES (10800, 115, 0, 5115, 5000, 0, 0);"
            ),
        );

        move_hourly_meter_tables(&mut conn, &dir).unwrap();
        assert_eq!(
            t1_rows(&conn),
            vec![
                (3_300, 100, 5_080, 4_980),
                (6_900, 130, 5_110, 4_980),
                (10_500, 110, 5_110, 5_000),
                (10_800, 115, 5_115, 5_000)
            ]
        );
        assert_old_tables_gone(&conn);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn estimates_from_the_net_value_if_no_newer_registers_exist() {
        // 0.1.0's layout, without the register columns.
        let (dir, mut conn) = old_database(
            "0-1-0",
            "CREATE TABLE meter_electricity (bucket_start INTEGER NOT NULL PRIMARY KEY,
                net_t1_wh INTEGER NOT NULL, net_t2_wh INTEGER NOT NULL);
             INSERT INTO meter_electricity VALUES (0, -40, 0);",
        );

        move_hourly_meter_tables(&mut conn, &dir).unwrap();
        assert_eq!(t1_rows(&conn), vec![(3_300, -40, 0, 40)]);
        assert_old_tables_gone(&conn);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn prefers_an_archived_day_file_over_the_hourly_values() {
        let (dir, mut conn) = old_database(
            "archive",
            &format!(
                "{TABLES_0_2_0}
                 INSERT INTO meter_electricity (bucket_start, net_t1_wh, net_t2_wh) VALUES (0, 1, 1), (86400, 9, 9);"
            ),
        );
        // Day 0 still has its day-file, day 1 has a broken one.
        let mut store = db::RawStore::new(dir.clone());
        for timestamp in [0, 300] {
            let record = |kind, value| Record { kind, timestamp, value };
            let records = vec![
                record("E-import-T1", 7 + timestamp),
                record("E-export-T1", 2),
                record("E-import-T2", 0),
                record("E-export-T2", 0),
            ];
            store.insert(&Telegram { timestamp, records }).unwrap();
        }
        drop(store);
        std::fs::write(db::day_file_path(&dir, 1), b"not a database").unwrap();

        move_hourly_meter_tables(&mut conn, &dir).unwrap();
        assert_eq!(t1_rows(&conn), vec![(0, 5, 7, 2), (300, 305, 307, 2), (SECONDS_PER_DAY + 3_300, 9, 9, 0)]);
        assert_old_tables_gone(&conn);
        assert!(db::day_file_path(&dir, 0).exists(), "the archive itself stays where it is");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
