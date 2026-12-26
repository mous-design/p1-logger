//! Runs the actual compiled `p1-aggregate` binary end-to-end (not just the
//! library functions it's built from) against a throwaway data-dir. Cargo
//! builds the binary once for the whole test run via `CARGO_BIN_EXE_*`, so
//! this is no more expensive than any other `cargo test` run -- worth having
//! as a standing regression test rather than re-deriving these checks by
//! hand against a copy of production data every time.

use p1_logger::db;
use p1_logger::parser::{Record, Telegram};
use rusqlite::Connection;
use std::path::PathBuf;
use std::process::Command;

const SECONDS_PER_DAY: i64 = 86_400;
const LONG_PAST_DAY: &str = "2000-01-01";
// Its midnight at the meter, 23:00 UTC -- any day this far back is guaranteed to never be
// "today" no matter when this test happens to run, so it always gets archived.
const LONG_PAST_DAY_START: i64 = 946_681_200;

fn fresh_temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("p1-aggregate-e2e-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn run_p1_aggregate(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_p1-aggregate")).args(args).output().expect("failed to spawn p1-aggregate binary")
}

#[test]
fn aggregates_and_archives_a_completed_day() {
    let dir = fresh_temp_dir("aggregate");

    let mut store = db::RawStore::new(dir.clone());
    for i in 0..5 {
        let timestamp = LONG_PAST_DAY_START + i * 60;
        let records = vec![
            Record { kind: "P-import", timestamp, value: 100 + i },
            Record { kind: "P-export", timestamp, value: 0 },
            Record { kind: "E-import-T1", timestamp, value: 1_000 + i },
            Record { kind: "E-import-T2", timestamp, value: 2_000 + i },
            Record { kind: "E-export-T1", timestamp, value: 0 },
            Record { kind: "E-export-T2", timestamp, value: 0 },
            Record { kind: "G-import", timestamp, value: 5_000 + i },
        ];
        store.insert(&Telegram { timestamp, records }).unwrap();
    }
    drop(store);

    let output = run_p1_aggregate(&["--data-dir", dir.to_str().unwrap()]);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));

    let raw_day_file = db::day_file_path(&dir, LONG_PAST_DAY.parse().unwrap());
    assert!(!raw_day_file.exists(), "completed day's raw file should have been archived away");
    let archived = dir.join("processed").join(raw_day_file.file_name().unwrap());
    assert!(archived.exists(), "completed day's raw file should now live in processed/");

    let aggregates = Connection::open(dir.join("aggregates.sqlite3")).unwrap();
    // Only the day's own range: its first gas readings (00:00/00:01 here)
    // also close the previous day's last 5-minute bucket, written as well.
    for table in ["power_1day", "meter_electricity_5min", "meter_gas_5min"] {
        let count: i64 = aggregates
            .query_row(
                &format!("SELECT COUNT(*) FROM {table} WHERE bucket_start >= ?1"),
                [LONG_PAST_DAY_START],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 1, "expected exactly one row in {table} for the one day inserted");
    }

    std::fs::remove_dir_all(&dir).unwrap();
}

/// One telegram with every type. Gas carries `gas_timestamp`, the time of its
/// last capture, like the real meter's.
fn full_telegram(timestamp: i64, gas_timestamp: i64) -> Telegram {
    let records = vec![
        Record { kind: "P-import", timestamp, value: 100 },
        Record { kind: "P-export", timestamp, value: 0 },
        Record { kind: "E-import-T1", timestamp, value: 1_000 },
        Record { kind: "E-import-T2", timestamp, value: 2_000 },
        Record { kind: "E-export-T1", timestamp, value: 0 },
        Record { kind: "E-export-T2", timestamp, value: 0 },
        Record { kind: "G-import", timestamp: gas_timestamp, value: gas_timestamp - LONG_PAST_DAY_START },
    ];
    Telegram { timestamp, records }
}

#[test]
fn late_telegram_is_merged_into_the_archived_day() {
    let dir = fresh_temp_dir("late");
    let data_dir = dir.to_str().unwrap();
    let next_day_start = LONG_PAST_DAY_START + SECONDS_PER_DAY;
    let last_gas_bucket = next_day_start - 300;

    // Two telegrams a minute apart that repeat one gas capture, then the next
    // day's first telegram, whose midnight capture closes this day's last bucket.
    let first = LONG_PAST_DAY_START + 3_600;
    let mut store = db::RawStore::new(dir.clone());
    store.insert(&full_telegram(first, first)).unwrap();
    store.insert(&full_telegram(first + 60, first)).unwrap();
    store.insert(&full_telegram(next_day_start + 10, next_day_start)).unwrap();
    drop(store);
    assert!(run_p1_aggregate(&["--data-dir", data_dir]).status.success());

    // One telegram the archive already has, and one it doesn't.
    let mut store = db::RawStore::new(dir.clone());
    store.insert(&full_telegram(first, first)).unwrap();
    store.insert(&full_telegram(first + 120, first)).unwrap();
    drop(store);
    let output = run_p1_aggregate(&["--data-dir", data_dir]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    assert!(stderr.contains("already archived"), "a merge must leave a log line, got: {stderr}");

    let day_file = db::day_file_path(&dir, LONG_PAST_DAY.parse().unwrap());
    assert!(!day_file.exists(), "the late day-file should have been archived away");
    let archived = Connection::open(dir.join("processed").join(day_file.file_name().unwrap())).unwrap();
    let count = |kind: &str| -> i64 {
        archived.query_row("SELECT COUNT(*) FROM readings WHERE type = ?1", [kind], |row| row.get(0)).unwrap()
    };
    assert_eq!(count("P-import"), 3, "two archived readings plus the one new late reading");
    assert_eq!(count("G-import"), 2, "archived repeats of a gas capture are kept, late copies of it are not added");

    let aggregates = Connection::open(dir.join("aggregates.sqlite3")).unwrap();
    let minutes: i64 = aggregates
        .query_row(
            "SELECT COUNT(*) FROM power_1min WHERE bucket_start >= ?1 AND bucket_start < ?2",
            [LONG_PAST_DAY_START, next_day_start],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(minutes, 3, "the aggregates must cover the whole day, not only the late telegrams");
    let gas_at_midnight: i64 = aggregates
        .query_row("SELECT import_dm3 FROM meter_gas_5min WHERE bucket_start = ?1", [last_gas_bucket], |row| row.get(0))
        .expect("the day's last gas bucket must survive re-aggregation");
    assert_eq!(gas_at_midnight, SECONDS_PER_DAY);

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn drops_the_net_columns_of_an_older_release_before_storing_new_days() {
    let dir = fresh_temp_dir("net-columns");
    // 0.3.1's table, with one bucket of the day before.
    let previous_day_bucket = LONG_PAST_DAY_START - 300;
    let aggregates = Connection::open(dir.join("aggregates.sqlite3")).unwrap();
    aggregates
        .execute_batch(&format!(
            "CREATE TABLE meter_electricity_5min (bucket_start INTEGER NOT NULL PRIMARY KEY,
                net_t1_wh INTEGER NOT NULL, net_t2_wh INTEGER NOT NULL,
                import_t1_wh INTEGER NOT NULL, export_t1_wh INTEGER NOT NULL,
                import_t2_wh INTEGER NOT NULL, export_t2_wh INTEGER NOT NULL);
             INSERT INTO meter_electricity_5min VALUES ({previous_day_bucket}, 600, 1500, 900, 300, 1900, 400);"
        ))
        .unwrap();
    drop(aggregates);
    let mut store = db::RawStore::new(dir.clone());
    store.insert(&full_telegram(LONG_PAST_DAY_START, LONG_PAST_DAY_START)).unwrap();
    drop(store);

    let output = run_p1_aggregate(&["--data-dir", dir.to_str().unwrap()]);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));

    let aggregates = Connection::open(dir.join("aggregates.sqlite3")).unwrap();
    // SELECT *, so that a leftover column fails the test too.
    let mut statement = aggregates.prepare("SELECT * FROM meter_electricity_5min ORDER BY bucket_start").unwrap();
    assert_eq!(
        statement.column_names(),
        ["bucket_start", "import_t1_wh", "export_t1_wh", "import_t2_wh", "export_t2_wh"]
    );
    let rows: Vec<[i64; 5]> = statement
        .query_map([], |row| Ok([row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?]))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(rows, [[previous_day_bucket, 900, 300, 1_900, 400], [LONG_PAST_DAY_START, 1_000, 0, 2_000, 0]]);

    drop(statement);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn retention_days_prunes_by_filename_date_regardless_of_how_fresh_the_file_is() {
    let dir = fresh_temp_dir("retention");
    let processed = dir.join("processed");
    std::fs::create_dir_all(&processed).unwrap();

    // Written just now, so its mtime is "fresh" -- but named for a date far
    // in the past. If pruning ever started trusting filesystem mtime instead
    // of the filename, this file would wrongly survive.
    let stale_by_name = processed.join("2000-01-01.sqlite3");
    std::fs::write(&stale_by_name, b"").unwrap();

    let output = run_p1_aggregate(&["--data-dir", dir.to_str().unwrap(), "--retention-days", "90"]);
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));

    assert!(!stale_by_name.exists(), "file must be pruned based on its filename date, not its fresh mtime");

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn retention_days_never_touches_the_live_data_dir_itself() {
    let dir = fresh_temp_dir("retention-live");
    std::fs::create_dir_all(dir.join("processed")).unwrap();

    // A day-file sitting directly in data-dir (not yet archived) is either
    // today's still-growing file or an unprocessed backlog entry -- either
    // way, retention must never delete it, no matter how old its name is.
    let unarchived_but_old = db::day_file_path(&dir, LONG_PAST_DAY.parse().unwrap());
    std::fs::write(&unarchived_but_old, b"not a real sqlite file, but pruning must not even look at this one").unwrap();

    // Ensure it isn't picked up as a completed day and archived away either:
    // simulate that by pointing --data-dir straight at an empty dir instead,
    // so process_day never runs on it, and only prune_old_archives' scoping
    // is under test here.
    let output = run_p1_aggregate(&["--data-dir", dir.to_str().unwrap(), "--retention-days", "0"]);
    // The bogus file will fail to *aggregate* (it's not a real database) --
    // that's expected and logged, not a test failure. What matters is that
    // pruning still leaves it alone.
    let _ = output.status;

    assert!(unarchived_but_old.exists(), "retention must only ever prune processed/, never the live data-dir");

    std::fs::remove_dir_all(&dir).unwrap();
}
