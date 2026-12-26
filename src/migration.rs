//! Upgrades `aggregates.sqlite3` files written by older releases.
//!
//! To add a migration, add it to const `MIGRATIONS`. `run` makes the backup.

use crate::aggregate::{self, ElectricityMeterBucket};
use crate::db;
use chrono::{DateTime, NaiveDate};
use rusqlite::{Connection, OptionalExtension, Result, Transaction};
use std::error::Error;
use std::fs::{self, File};
use std::path::{Path, PathBuf};

const SECONDS_PER_HOUR: i64 = 3_600;
const SECONDS_PER_DAY: i64 = 86_400;

type UpgradeResult = Result<(), Box<dyn Error>>;

struct Migration {
    /// Whether the database still has the old layout.
    is_needed: fn(&Connection) -> Result<bool>,
    apply: fn(&mut Connection, &Path) -> UpgradeResult,
}

/// In the order they have to run. The net columns go first, because the hourly
/// migration stores 5-minute buckets: the old columns are NOT NULL, so an
/// insert without them fails. The days go last, because the hourly migration
/// can still add minutes.
const MIGRATIONS: [Migration; 3] = [
    Migration { is_needed: has_net_electricity_columns, apply: drop_net_electricity_columns },
    Migration { is_needed: has_hourly_meter_tables, apply: move_hourly_meter_tables },
    Migration { is_needed: has_utc_power_days, apply: rebuild_power_days },
];

/// Upgrades the database of any older release to the current layout, after
/// making a backup of it. Does nothing if it already has that layout. Call it
/// before anything else uses the database. Safe to interrupt: the next run
/// picks up where it stopped.
///
/// `data_dir` holds the raw day-files, which can supply more detail than the
/// old aggregates have.
pub fn run(conn: &mut Connection, data_dir: &Path) -> UpgradeResult {
    for migration in MIGRATIONS {
        if (migration.is_needed)(conn)? {
            back_up(conn, data_dir)?;
            (migration.apply)(conn, data_dir)?;
        }
    }
    Ok(())
}

fn backup_path(data_dir: &Path) -> PathBuf {
    data_dir.join(concat!("aggregates-before-", env!("CARGO_PKG_VERSION"), ".sqlite3"))
}

/// Copies the database to `backup_path`. A backup that is already there stays:
/// an earlier migration made it, in this run or in one that got interrupted,
/// so it holds the original.
fn back_up(conn: &Connection, data_dir: &Path) -> UpgradeResult {
    let backup = backup_path(data_dir);
    if backup.try_exists()? {
        log::info!("upgrade: keeping the backup that is already there, {}", backup.display());
        return Ok(());
    }
    // Under another name until it is complete, so that half a copy is never
    // taken for a backup.
    let unfinished = backup.with_extension("tmp");
    if unfinished.try_exists()? {
        fs::remove_file(&unfinished)?;
    }
    // Not a file copy: that would miss what is still in the -wal file.
    conn.execute("VACUUM INTO ?1", [unfinished.to_str().ok_or("data-dir path isn't valid UTF-8")?])?;
    File::open(&unfinished)?.sync_all()?;
    fs::rename(&unfinished, &backup)?;
    log::info!("upgrade: made a backup, {}", backup.display());
    Ok(())
}

fn has_net_electricity_columns(conn: &Connection) -> Result<bool> {
    column_exists(conn, "meter_electricity_5min", "net_t1_wh")
}

/// Up to 0.3.1 `meter_electricity_5min` also held the net registers, which
/// are import minus export and so said nothing new.
fn drop_net_electricity_columns(conn: &mut Connection, _data_dir: &Path) -> UpgradeResult {
    let tx = conn.transaction()?;
    tx.execute_batch(
        "ALTER TABLE meter_electricity_5min DROP COLUMN net_t1_wh;
         ALTER TABLE meter_electricity_5min DROP COLUMN net_t2_wh;",
    )?;
    tx.commit()?;
    log::info!("upgrade: dropped the net columns from meter_electricity_5min");
    Ok(())
}

fn has_hourly_meter_tables(conn: &Connection) -> Result<bool> {
    Ok(table_exists(conn, "meter_electricity")? || table_exists(conn, "meter_gas")?)
}

/// Up to 0.2.0 the meter registers were stored per hour, in
/// `meter_electricity` and `meter_gas`. Brings that history into the 5-minute
/// tables, with the most detail still available, and drops the old tables:
///
/// 1. Days that still have a raw day-file are aggregated again, at full
///    detail. That includes the days waiting to be aggregated for the first
///    time: `estimate_registers` needs newer registers to count back from.
/// 2. The hours that are left are converted, one bucket per hour.
///
/// Every run only picks up the hours that aren't in the 5-minute tables yet.
fn move_hourly_meter_tables(conn: &mut Connection, data_dir: &Path) -> UpgradeResult {
    let has_electricity = table_exists(conn, "meter_electricity")?;
    let has_gas = table_exists(conn, "meter_gas")?;

    let mut days: Vec<NaiveDate> = db::day_files(data_dir)?.into_iter().map(|(day, _)| day).collect();
    if has_electricity {
        days.extend(uncovered_days(conn, "meter_electricity")?);
    }
    if has_gas {
        days.extend(uncovered_days(conn, "meter_gas")?);
    }
    days.sort_unstable();
    days.dedup();
    for day in days {
        aggregate_raw_day(conn, data_dir, day);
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
    Ok(tx.commit()?)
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

/// UTC days: that is what the day-files of those releases covered.
fn uncovered_days(conn: &Connection, hourly: &str) -> Result<Vec<NaiveDate>> {
    let sql = format!("SELECT bucket_start {} ORDER BY bucket_start", uncovered(hourly));
    let utc_date = |bucket_start| {
        DateTime::from_timestamp(bucket_start, 0).expect("bucket_start in representable range").date_naive()
    };
    let mut days: Vec<NaiveDate> =
        conn.prepare(&sql)?.query_map([], |row| row.get(0).map(utc_date))?.collect::<Result<_>>()?;
    days.dedup();
    Ok(days)
}

/// A day that can't be read is logged and left for the conversion: its hourly
/// values are still there, so one bad day-file must not block the upgrade.
fn aggregate_raw_day(conn: &mut Connection, data_dir: &Path, day: NaiveDate) {
    // The archive first: if a day has both, the other file only holds late
    // readings.
    let candidates = [db::processed_dir(data_dir), data_dir.to_path_buf()].map(|dir| db::day_file_path(&dir, day));
    let Some(path) = candidates.into_iter().find(|path| path.exists()) else {
        return;
    };
    // Quiet: a day's anomalies are logged once, when it is archived.
    let result = Connection::open(&path).and_then(|raw_conn| aggregate::store_day_file(conn, &raw_conn, true));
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
    let has_registers = column_exists(tx, "meter_electricity", "import_t1_wh")?;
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
        let bucket = match (row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?) {
            (Some(import_t1_wh), Some(export_t1_wh), Some(import_t2_wh), Some(export_t2_wh)) => {
                ElectricityMeterBucket { bucket_start, import_t1_wh, export_t1_wh, import_t2_wh, export_t2_wh }
            }
            _ => {
                estimated += 1;
                estimate_registers(bucket_start, row.get(1)?, row.get(2)?, next_bucket(tx, bucket_start)?)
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
            let used_t1 = (next.import_t1_wh - next.export_t1_wh) - net_t1_wh;
            let used_t2 = (next.import_t2_wh - next.export_t2_wh) - net_t2_wh;
            (
                next.import_t1_wh - used_t1.max(0),
                next.export_t1_wh - (-used_t1).max(0),
                next.import_t2_wh - used_t2.max(0),
                next.export_t2_wh - (-used_t2).max(0),
            )
        }
        None => (net_t1_wh.max(0), (-net_t1_wh).max(0), net_t2_wh.max(0), (-net_t2_wh).max(0)),
    };
    ElectricityMeterBucket { bucket_start, import_t1_wh, export_t1_wh, import_t2_wh, export_t2_wh }
}

fn next_bucket(tx: &Transaction, bucket_start: i64) -> Result<Option<ElectricityMeterBucket>> {
    tx.prepare_cached(
        "SELECT bucket_start, import_t1_wh, export_t1_wh, import_t2_wh, export_t2_wh
         FROM meter_electricity_5min WHERE bucket_start > ?1 ORDER BY bucket_start LIMIT 1",
    )?
    .query_row([bucket_start], |row| {
        Ok(ElectricityMeterBucket {
            bucket_start: row.get(0)?,
            import_t1_wh: row.get(1)?,
            export_t1_wh: row.get(2)?,
            import_t2_wh: row.get(3)?,
            export_t2_wh: row.get(4)?,
        })
    })
    .optional()
}

fn insert_electricity(tx: &Transaction, bucket: &ElectricityMeterBucket) -> Result<()> {
    tx.prepare_cached(
        "INSERT INTO meter_electricity_5min
         (bucket_start, import_t1_wh, export_t1_wh, import_t2_wh, export_t2_wh)
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )?
    .execute((
        bucket.bucket_start,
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

/// Midnight UTC is 01:00 or 02:00 at the meter, so never the start of a day
/// there.
fn has_utc_power_days(conn: &Connection) -> Result<bool> {
    conn.prepare("SELECT 1 FROM power_1day WHERE bucket_start % ?1 = 0")?.exists([SECONDS_PER_DAY])
}

/// Up to 0.4.0 `power_1day` held UTC days instead of days at the meter.
/// `power_1min` goes back just as far, also for days whose raw day-file is
/// already pruned.
fn rebuild_power_days(conn: &mut Connection, _data_dir: &Path) -> UpgradeResult {
    let tx = conn.transaction()?;
    let minutes: Vec<i64> = tx
        .prepare("SELECT bucket_start FROM power_1min ORDER BY bucket_start")?
        .query_map([], |row| row.get(0))?
        .collect::<Result<_>>()?;
    tx.execute("DELETE FROM power_1day", [])?;
    aggregate::rebuild_power_days(&tx, minutes.into_iter())?;
    tx.commit()?;
    log::info!("upgrade: rebuilt the daily power per day at the meter instead of per UTC day");
    Ok(())
}

fn table_exists(conn: &Connection, table: &str) -> Result<bool> {
    conn.prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1")?.exists([table])
}

fn column_exists(conn: &Connection, table: &str, column: &str) -> Result<bool> {
    conn.prepare("SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2")?.exists([table, column])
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

    const DATABASE_0_3_1: &str = "
        DROP TABLE meter_electricity_5min;
        CREATE TABLE meter_electricity_5min (bucket_start INTEGER NOT NULL PRIMARY KEY,
            net_t1_wh INTEGER NOT NULL, net_t2_wh INTEGER NOT NULL,
            import_t1_wh INTEGER NOT NULL, export_t1_wh INTEGER NOT NULL,
            import_t2_wh INTEGER NOT NULL, export_t2_wh INTEGER NOT NULL);
        INSERT INTO meter_electricity_5min VALUES (0, 10, 20, 11, 1, 22, 2), (300, 30, 40, 31, 1, 42, 2);";

    /// An aggregates file in an otherwise empty data-dir, with an older
    /// release's tables and rows added.
    fn old_database(label: &str, sql: &str) -> (PathBuf, Connection) {
        let dir = std::env::temp_dir().join(format!("p1-migration-{label}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let conn = open_aggregates_db(&dir.join("aggregates.sqlite3")).unwrap();
        conn.execute_batch(sql).unwrap();
        (dir, conn)
    }

    /// Every row as (bucket_start, import T1, export T1).
    fn t1_rows(conn: &Connection) -> Vec<(i64, i64, i64)> {
        conn.prepare("SELECT bucket_start, import_t1_wh, export_t1_wh FROM meter_electricity_5min ORDER BY 1")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<Result<_>>()
            .unwrap()
    }

    /// A raw day-file in `dir` with these (timestamp, import T1, export T1).
    fn write_day_file(dir: &Path, t1_registers: &[(i64, i64, i64)]) {
        let mut store = db::RawStore::new(dir.to_path_buf());
        for &(timestamp, import_t1, export_t1) in t1_registers {
            let record = |kind, value| Record { kind, timestamp, value };
            let records = vec![
                record("E-import-T1", import_t1),
                record("E-export-T1", export_t1),
                record("E-import-T2", 0),
                record("E-export-T2", 0),
            ];
            store.insert(&Telegram { timestamp, records }).unwrap();
        }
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
    fn leaves_a_current_database_alone_without_a_backup() {
        let (dir, mut conn) = old_database("current", "INSERT INTO meter_electricity_5min VALUES (0, 11, 1, 22, 2);");

        run(&mut conn, &dir).unwrap();
        assert_eq!(t1_rows(&conn), vec![(0, 11, 1)]);
        assert!(!backup_path(&dir).exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn backs_up_the_original_before_an_upgrade() {
        let (dir, mut conn) = old_database("backup", DATABASE_0_3_1);
        // Left behind by a backup that got interrupted.
        fs::write(backup_path(&dir).with_extension("tmp"), b"half a copy").unwrap();

        run(&mut conn, &dir).unwrap();
        let backup = Connection::open(backup_path(&dir)).unwrap();
        assert!(column_exists(&backup, "meter_electricity_5min", "net_t1_wh").unwrap());
        assert_eq!(t1_rows(&backup), vec![(0, 11, 1), (300, 31, 1)]);
        assert!(!backup_path(&dir).with_extension("tmp").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn keeps_the_backup_of_an_interrupted_upgrade() {
        let (dir, mut conn) = old_database("backup-kept", DATABASE_0_3_1);
        fs::write(backup_path(&dir), b"the original").unwrap();

        run(&mut conn, &dir).unwrap();
        assert_eq!(fs::read(backup_path(&dir)).unwrap(), b"the original");
        assert_eq!(t1_rows(&conn).len(), 2);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn changes_nothing_if_the_backup_fails() {
        let (dir, mut conn) = old_database("backup-fails", DATABASE_0_3_1);
        // A directory in the way of the copy.
        fs::create_dir(backup_path(&dir).with_extension("tmp")).unwrap();

        run(&mut conn, &dir).expect_err("an upgrade without a backup must not start");
        assert!(column_exists(&conn, "meter_electricity_5min", "net_t1_wh").unwrap());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn drops_the_net_columns_and_keeps_the_registers() {
        let (dir, mut conn) = old_database("net-columns", DATABASE_0_3_1);

        run(&mut conn, &dir).unwrap();
        assert!(!column_exists(&conn, "meter_electricity_5min", "net_t1_wh").unwrap());
        assert!(!column_exists(&conn, "meter_electricity_5min", "net_t2_wh").unwrap());
        assert_eq!(t1_rows(&conn), vec![(0, 11, 1), (300, 31, 1)]);

        run(&mut conn, &dir).expect("nothing left to do on the next run");
        assert_eq!(t1_rows(&conn).len(), 2);
        fs::remove_dir_all(&dir).unwrap();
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

        run(&mut conn, &dir).unwrap();
        assert_eq!(t1_rows(&conn), vec![(3_300, 11, 1), (6_900, 31, 1)]);
        assert_eq!(gas_rows(&conn), vec![(3_000, 100), (6_600, 200)]);
        assert_old_tables_gone(&conn);

        run(&mut conn, &dir).expect("nothing left to do on the next run");
        assert_eq!(t1_rows(&conn).len(), 2);
        assert!(table_exists(&Connection::open(backup_path(&dir)).unwrap(), "meter_electricity").unwrap());
        fs::remove_dir_all(&dir).unwrap();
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

        run(&mut conn, &dir).unwrap();
        assert_eq!(gas_rows(&conn), vec![(3_000, 100), (3_900, 150), (6_900, 201)]);
        assert_old_tables_gone(&conn);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn estimates_missing_registers_back_from_the_first_real_ones() {
        // Net T1 goes 100 -> 130 (+30: import) -> 110 (-20: export) -> 115 (+5: import).
        let (dir, mut conn) = old_database(
            "estimate",
            &format!(
                "{TABLES_0_2_0}
                 INSERT INTO meter_electricity (bucket_start, net_t1_wh, net_t2_wh) VALUES (0, 100, 0), (3600, 130, 0), (7200, 110, 0);
                 INSERT INTO meter_electricity_5min VALUES (10800, 5115, 5000, 0, 0);"
            ),
        );

        run(&mut conn, &dir).unwrap();
        assert_eq!(
            t1_rows(&conn),
            vec![(3_300, 5_080, 4_980), (6_900, 5_110, 4_980), (10_500, 5_110, 5_000), (10_800, 5_115, 5_000)]
        );
        assert_old_tables_gone(&conn);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn estimates_back_from_a_day_that_is_still_waiting_to_be_aggregated() {
        let (dir, mut conn) = old_database(
            "waiting",
            &format!(
                "{TABLES_0_2_0}
                 INSERT INTO meter_electricity (bucket_start, net_t1_wh, net_t2_wh) VALUES (0, 100, 0);"
            ),
        );
        // Net T1 goes 100 -> 115 (+15: import).
        write_day_file(&dir, &[(SECONDS_PER_DAY, 5_115, 5_000)]);

        run(&mut conn, &dir).unwrap();
        assert_eq!(t1_rows(&conn), vec![(3_300, 5_100, 5_000), (SECONDS_PER_DAY, 5_115, 5_000)]);
        assert_old_tables_gone(&conn);
        fs::remove_dir_all(&dir).unwrap();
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

        run(&mut conn, &dir).unwrap();
        assert_eq!(t1_rows(&conn), vec![(3_300, 0, 40)]);
        assert_old_tables_gone(&conn);
        fs::remove_dir_all(&dir).unwrap();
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
        let processed_dir = db::processed_dir(&dir);
        fs::create_dir(&processed_dir).unwrap();
        write_day_file(&processed_dir, &[(0, 7, 2), (300, 307, 2)]);
        fs::write(processed_dir.join("1970-01-02.sqlite3"), b"not a database").unwrap();

        run(&mut conn, &dir).unwrap();
        assert_eq!(t1_rows(&conn), vec![(0, 7, 2), (300, 307, 2), (SECONDS_PER_DAY + 3_300, 9, 0)]);
        assert_old_tables_gone(&conn);
        assert!(processed_dir.join("1970-01-01.sqlite3").exists(), "the archive itself stays where it is");
        fs::remove_dir_all(&dir).unwrap();
    }
}
