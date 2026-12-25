//! Turns the raw day-files into the aggregates that `p1-web` shows: power per
//! minute and per day, and the electricity and gas registers per five minutes.

mod args;
mod run;

use p1_logger::{aggregate, logging, migration};
use std::process::ExitCode;

fn main() -> ExitCode {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let args = match args::parse_args(&raw_args) {
        Ok(args) => args,
        Err(err) => {
            eprintln!("error: {err}");
            eprintln!("usage: p1-aggregate --data-dir <dir> [--retention-days <n>] [-l] [-q]");
            return ExitCode::FAILURE;
        }
    };

    logging::init_logging("p1-aggregate", args.want_syslog, !args.quiet);

    let aggregates_path = args.data_dir.join("aggregates.sqlite3");
    let mut aggregates_conn =
        aggregate::open_aggregates_db(&aggregates_path).expect("failed to open aggregates database");
    migration::run(&mut aggregates_conn, &args.data_dir).expect("failed to upgrade aggregates database");

    run::run(args.data_dir, args.retention_days, aggregates_conn)
}
