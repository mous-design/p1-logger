use chrono::{Days, NaiveDate};
use p1_logger::calendar::Calendar;
use p1_logger::{aggregate, db};
use rusqlite::Connection;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Scans `data_dir` for day-files, computes and writes each completed day's
/// aggregates into `aggregates_conn`, archives what it can into
/// `processed/`, and (if `retention_days` is set) prunes archived day-files
/// past the retention window.
pub fn run(data_dir: PathBuf, retention_days: Option<u32>, mut aggregates_conn: Connection) -> ExitCode {
    let today = Calendar::of_meter().today();
    let processed_dir = db::processed_dir(&data_dir);
    std::fs::create_dir_all(&processed_dir).expect("failed to create processed dir");

    let mut day_files = db::day_files(&data_dir).expect("failed to scan data-dir");
    day_files.sort_unstable();

    for (day, path) in &day_files {
        match process_day(&mut aggregates_conn, &processed_dir, today, *day, path) {
            Ok(archived) if archived => log::info!("aggregated and archived {}", path.display()),
            Ok(_) => log::info!("aggregated {} (today, not archived)", path.display()),
            // A bad day shouldn't block every day after it forever -- log
            // and move on, the file stays put and gets retried next run.
            Err(err) => log::error!("failed to process {}: {err}", path.display()),
        }
    }

    if let Some(retention_days) = retention_days {
        prune_old_archives(&processed_dir, today - Days::new(retention_days.into()));
    }

    ExitCode::SUCCESS
}

/// Deletes archived raw day-files older than the retention window. The raw
/// per-second data is ~56MB/day (see docs/adr/0002) -- fine for a while, but not
/// forever on a Pi's SD card, so this is opt-in via `--retention-days`
/// rather than an unconditional default. Only ever touches `processed/`:
/// today's still-growing file, and any not-yet-archived backlog, are never
/// in scope here regardless of how old they are.
fn prune_old_archives(processed_dir: &Path, cutoff: NaiveDate) {
    let entries = match std::fs::read_dir(processed_dir) {
        Ok(entries) => entries,
        Err(err) => {
            log::error!("failed to scan {} for pruning: {err}", processed_dir.display());
            return;
        }
    };
    for entry in entries {
        let path = match entry {
            Ok(entry) => entry.path(),
            Err(err) => {
                log::error!("failed to read a directory entry while pruning: {err}");
                continue;
            }
        };
        let Some(day) = db::parse_day_file_name(&path) else {
            continue;
        };
        if day < cutoff {
            match std::fs::remove_file(&path) {
                Ok(()) => log::info!("pruned {} (older than retention window)", path.display()),
                Err(err) => log::error!("failed to prune {}: {err}", path.display()),
            }
        }
    }
}

/// Computes and writes one day's aggregates, then archives the raw file
/// unless it's still today's (still being written by the logger). Returns
/// whether it was archived.
///
/// A completed day can already have an archive, if a telegram for it was
/// stored after it was archived. The day-file then holds only those late
/// readings, so it first takes over the archive's: the aggregates replace
/// whole buckets, and the rename below replaces the whole archive.
///
/// Today's file gets recomputed and rewritten every hour, so its anomaly
/// warnings are suppressed (`quiet`) until the one run where it's no longer
/// today -- that final, pre-archive computation is the only one where every
/// real anomaly gets logged, exactly once.
fn process_day(
    aggregates_conn: &mut Connection,
    processed_dir: &Path,
    today: NaiveDate,
    day: NaiveDate,
    path: &Path,
) -> Result<bool, Box<dyn std::error::Error>> {
    let is_today = day >= today;

    // Deliberately read-write, even though this only reads: the day-files
    // are WAL-mode, and closing the last connection is what checkpoints any
    // leftover -wal content back into the main file and deletes -wal/-shm.
    // The archive step below moves only the main file, so it relies on
    // exactly that. A read-only connection can't checkpoint: it would leave
    // -wal/-shm behind in the data-dir, and archive a file missing whatever
    // that -wal still held.
    let mut raw_conn = Connection::open(path)?;
    let archive_path = processed_dir.join(path.file_name().ok_or("day-file path has no filename")?);
    if !is_today && archive_path.try_exists()? {
        let new_readings = db::merge_archive_into(&mut raw_conn, &archive_path)?;
        log::warn!("{} was already archived; merged {new_readings} late readings into it", path.display());
    }
    aggregate::store_day_file(aggregates_conn, &raw_conn, is_today)?;
    drop(raw_conn);

    if is_today {
        return Ok(false);
    }
    std::fs::rename(path, archive_path)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prune_old_archives_deletes_only_files_strictly_older_than_cutoff() {
        let dir = std::env::temp_dir().join(format!("p1-aggregate-prune-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let cutoff = "2026-07-16".parse().unwrap();
        let old = db::day_file_path(&dir, cutoff - Days::new(1));
        let at_cutoff = db::day_file_path(&dir, cutoff);
        let newer = db::day_file_path(&dir, cutoff + Days::new(1));
        for path in [&old, &at_cutoff, &newer] {
            std::fs::write(path, b"").unwrap();
        }

        prune_old_archives(&dir, cutoff);

        assert!(!old.exists(), "the day before the cutoff should be pruned");
        assert!(at_cutoff.exists(), "the cutoff itself should be kept");
        assert!(newer.exists(), "the day after the cutoff should be kept");

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
