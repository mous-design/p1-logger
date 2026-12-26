use crate::calendar::Calendar;
use crate::parser::{Record, Telegram};
use chrono::NaiveDate;
use rusqlite::Connection;
use std::path::{Path, PathBuf};

/// Raw-reading store, one SQLite file per calendar day at the meter. A day on
/// which the clocks change gives a file of 23 or 25 hours; the timestamps in
/// it are UTC, so no hour is lost or doubled.
///
/// Pruning old day-files and building aggregates is out of scope here by
/// design: that's `p1-aggregate`'s job, not the writer's.
pub struct RawStore {
    dir: PathBuf,
    calendar: Calendar,
    open: Option<(NaiveDate, Connection)>,
}

impl RawStore {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir, calendar: Calendar::of_meter(), open: None }
    }

    /// Inserts every record from one telegram in a single transaction, so a
    /// crash mid-batch loses the whole telegram rather than part of it.
    /// Filed by the telegram's own timestamp (not a record's), since
    /// OBIS-code order isn't spec-guaranteed and the gas reading can carry
    /// a slightly different timestamp of its own -- so right around
    /// midnight, a gas record may land in the "wrong" day-file by a few
    /// seconds. Accepted trade-off: splitting a telegram across two day
    /// connections to avoid that would break the single-transaction
    /// guarantee for a once-a-day, few-second edge case.
    pub fn insert(&mut self, telegram: &Telegram) -> rusqlite::Result<()> {
        if telegram.records.is_empty() {
            return Ok(());
        }

        let day = self.calendar.date_of(telegram.timestamp);
        let is_correct_day_open = match &self.open {
            Some((open_day, _)) => *open_day == day,
            None => false,
        };
        if !is_correct_day_open {
            self.open = Some((day, open_day_file(&self.dir, day)?));
        }
        let (_, conn) = self.open.as_mut().unwrap();

        insert_records(conn, &telegram.records)
    }
}

fn insert_records(conn: &mut Connection, records: &[Record]) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    {
        let mut stmt = tx.prepare_cached("INSERT INTO readings (type, timestamp, value) VALUES (?1, ?2, ?3)")?;
        for record in records {
            stmt.execute((record.kind, record.timestamp, record.value))?;
        }
    }
    tx.commit()
}

fn open_day_file(dir: &Path, day: NaiveDate) -> rusqlite::Result<Connection> {
    let conn = Connection::open(day_file_path(dir, day))?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    // WAL's own default sync setting is safe under crashes/power loss
    // without fsync-ing on every single commit -- SQLite's default of
    // FULL does fsync every commit even in WAL mode, which is far more
    // fsync pressure than needed and was stalling the writer thread.
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS readings (
            type      TEXT    NOT NULL,
            timestamp INTEGER NOT NULL,
            value     INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_readings_type_timestamp
            ON readings (type, timestamp);",
    )?;
    Ok(conn)
}

/// Where completed day-files are archived.
pub fn processed_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("processed")
}

/// Every day-file in `dir` with its date, in no particular order.
pub fn day_files(dir: &Path) -> std::io::Result<Vec<(NaiveDate, PathBuf)>> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if let Some(day) = parse_day_file_name(&path) {
            files.push((day, path));
        }
    }
    Ok(files)
}

pub fn day_file_path(dir: &Path, day: NaiveDate) -> PathBuf {
    dir.join(format!("{}.sqlite3", day.format("%Y-%m-%d")))
}

/// The reverse of `day_file_path`: reads the date out of a raw day-file's
/// name. `None` for anything that isn't one of our own day-files (e.g.
/// `aggregates.sqlite3`), so callers can filter a directory listing with it.
///
/// The date is the local day at the meter.
pub fn parse_day_file_name(path: &Path) -> Option<NaiveDate> {
    // WAL mode leaves `<name>.sqlite3-wal`/`-shm` sidecar files next to the
    // real database. Their `file_stem()` is still the plain date (stem-splitting
    // only looks at the last '.'), so the extension must be checked too --
    // otherwise those sidecars get scanned in as if they were day-files.
    if path.extension().and_then(|ext| ext.to_str()) != Some("sqlite3") {
        return None;
    }
    NaiveDate::parse_from_str(path.file_stem()?.to_str()?, "%Y-%m-%d").ok()
}

/// Completes a late day-file with the readings of the same day's archive, so
/// that it can replace that archive without losing anything. Returns how many
/// readings the archive didn't have yet.
///
/// Late readings identical to an archived one are dropped first. That makes a
/// rerun after a crash harmless, and a replayed capture doesn't double the
/// day. The archive's own repeats (a gas capture is in every telegram until
/// the next one) all stay.
pub fn merge_archive_into(late: &mut Connection, archive: &Path) -> rusqlite::Result<i64> {
    let archive_name = archive.to_str().ok_or_else(|| rusqlite::Error::InvalidPath(archive.to_path_buf()))?;
    late.execute("ATTACH DATABASE ?1 AS archive", [archive_name])?;

    let tx = late.transaction()?;
    tx.execute(
        "DELETE FROM main.readings AS late WHERE EXISTS (
            SELECT 1 FROM archive.readings AS archived
            WHERE archived.type = late.type AND archived.timestamp = late.timestamp AND archived.value = late.value
        )",
        [],
    )?;
    let new_readings = tx.query_row("SELECT COUNT(*) FROM main.readings", [], |row| row.get(0))?;
    // In the archive's own order: for a doubled second, the last reading counts.
    tx.execute(
        "INSERT INTO main.readings (type, timestamp, value)
         SELECT type, timestamp, value FROM archive.readings ORDER BY rowid",
        [],
    )?;
    tx.commit()?;

    late.execute("DETACH DATABASE archive", [])?;
    Ok(new_readings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::Record;

    fn telegram_at(timestamp: i64, kind: &'static str, value: i64) -> Telegram {
        Telegram { timestamp, records: vec![Record { kind, timestamp, value }] }
    }

    #[test]
    fn parse_day_file_name_round_trips_with_day_file_path() {
        let dir = Path::new("data");
        let day = "2026-07-12".parse().unwrap();
        let path = day_file_path(dir, day);
        assert_eq!(path, dir.join("2026-07-12.sqlite3"));
        assert_eq!(parse_day_file_name(&path), Some(day));
    }

    #[test]
    fn parse_day_file_name_rejects_non_day_files() {
        assert_eq!(parse_day_file_name(Path::new("data/aggregates.sqlite3")), None);
    }

    #[test]
    fn parse_day_file_name_rejects_wal_and_shm_sidecar_files() {
        assert_eq!(parse_day_file_name(Path::new("data/2026-07-31.sqlite3-wal")), None);
        assert_eq!(parse_day_file_name(Path::new("data/2026-07-31.sqlite3-shm")), None);
    }

    #[test]
    fn inserts_land_in_a_day_file_named_by_date() {
        let dir = std::env::temp_dir().join(format!("p1-logger-db-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        let mut store = RawStore::new(dir.clone());
        // 2026-07-12 14:31:15 UTC
        store.insert(&telegram_at(1_783_866_675, "P-import", 220)).unwrap();

        let expected = dir.join("2026-07-12.sqlite3");
        assert!(expected.exists(), "expected {expected:?} to exist");

        let conn = Connection::open(&expected).unwrap();
        let (kind, timestamp, value): (String, i64, i64) = conn
            .query_row("SELECT type, timestamp, value FROM readings", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .unwrap();
        assert_eq!((kind.as_str(), timestamp, value), ("P-import", 1_783_866_675, 220));

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rotates_to_a_new_file_at_midnight_at_the_meter() {
        let dir = std::env::temp_dir().join(format!("p1-logger-db-test-rotate-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let midnight = chrono::DateTime::parse_from_rfc3339("2026-07-13T00:00:00+02:00").unwrap().timestamp();

        let mut store = RawStore::new(dir.clone());
        store.insert(&telegram_at(midnight - 1, "P-import", 1)).unwrap();
        assert!(!dir.join("2026-07-13.sqlite3").exists());
        store.insert(&telegram_at(midnight, "P-import", 2)).unwrap();

        assert!(dir.join("2026-07-12.sqlite3").exists());
        assert!(dir.join("2026-07-13.sqlite3").exists());

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
