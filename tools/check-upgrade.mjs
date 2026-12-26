// Checks that this version upgrades the database of every tagged release, and
// that the backup it makes can be restored. Run it with `./run check-upgrade`.
//
// Each old database is written by that release's own p1-aggregate, built from
// its tag, from simulated raw files. The result has to match what this version
// makes of the same raw files without any history to upgrade.

import { execFileSync, spawnSync } from "node:child_process";
import { cpSync, existsSync, mkdirSync, mkdtempSync, readdirSync, renameSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { DatabaseSync } from "node:sqlite";

const NEW_BINARY = resolve("target/debug/p1-aggregate");
// Kept between runs: a tag never changes, so its binary doesn't either.
const RELEASES_DIR = resolve("target/releases");

const STEP_SECONDS = 10;
const SECONDS_PER_HOUR = 3_600;
const SECONDS_PER_DAY = 86_400;

const NOW = Math.floor(Date.now() / 1000);
const TODAY = Math.floor(NOW / SECONDS_PER_DAY) * SECONDS_PER_DAY;
const YESTERDAY = TODAY - SECONDS_PER_DAY;
// The days the old release has aggregated before the upgrade. Yesterday and
// today are still waiting then.
const FIRST_DAY = TODAY - 3 * SECONDS_PER_DAY;
// The raw files here cover UTC days, like those of the releases up to 0.4.0.

function check(condition, message) {
  if (!condition) throw new Error(message);
}

function buildRelease(tag) {
  const binary = join(RELEASES_DIR, tag);
  if (existsSync(binary)) return binary;
  console.log(`building p1-aggregate ${tag}...`);
  const source = mkdtempSync(join(tmpdir(), `p1-${tag}-`));
  const buildDir = join(RELEASES_DIR, "build");
  try {
    const archive = execFileSync("git", ["archive", tag], { maxBuffer: 1 << 30 });
    execFileSync("tar", ["-x", "-C", source], { input: archive });
    execFileSync("cargo", ["build", "--quiet", "--locked", "--bin", "p1-aggregate", "--manifest-path", join(source, "Cargo.toml")], {
      env: { ...process.env, CARGO_TARGET_DIR: buildDir },
      stdio: "inherit",
    });
    renameSync(join(buildDir, "debug", "p1-aggregate"), binary);
  } finally {
    rmSync(source, { recursive: true, force: true });
  }
  return binary;
}

const rawFileName = (day) => `${new Date(day * 1000).toISOString().slice(0, 10)}.sqlite3`;

/** Import and export both keep counting, so that swapping any two registers
 * or losing a bucket shows. */
function writeRawFile(dir, day) {
  const db = new DatabaseSync(join(dir, rawFileName(day)));
  db.exec("CREATE TABLE readings (type TEXT NOT NULL, timestamp INTEGER NOT NULL, value INTEGER NOT NULL)");
  db.exec("CREATE INDEX idx_readings_type_timestamp ON readings (type, timestamp)");
  const insert = db.prepare("INSERT INTO readings VALUES (?, ?, ?)");
  db.exec("BEGIN");
  for (let t = day; t < Math.min(day + SECONDS_PER_DAY, NOW); t += STEP_SECONDS) {
    const step = (t - FIRST_DAY) / STEP_SECONDS;
    const importing = Math.floor(t / 600) % 2 === 0;
    insert.run("P-import", t, importing ? 300 : 0);
    insert.run("P-export", t, importing ? 0 : 200);
    insert.run("E-import-T1", t, 1_000_000 + Math.floor(step / 3));
    insert.run("E-export-T1", t, 2_000_000 + Math.floor(step / 7));
    insert.run("E-import-T2", t, 3_000_000 + Math.floor(step / 2));
    insert.run("E-export-T2", t, 4_000_000 + Math.floor(step / 5));
    // The capture that every telegram repeats until the next one.
    if (t % 300 === 0) insert.run("G-import", t, 500_000 + (t - FIRST_DAY) / 60);
  }
  db.exec("COMMIT");
  db.close();
}

function aggregate(binary, dataDir) {
  const { status, stderr } = spawnSync(binary, ["--data-dir", dataDir], { encoding: "utf8" });
  check(status === 0 && !stderr.includes("ERROR"), `${binary} failed:\n${stderr}`);
}

/** Every table with its columns and rows. Empty tables only count if asked
 * for: a new version already adds its own before it makes the backup. */
function readDatabase(path, { withEmpty }) {
  const db = new DatabaseSync(path, { readOnly: true });
  const tables = {};
  for (const { name } of db.prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name").all()) {
    const columns = db.prepare("SELECT name FROM pragma_table_info(?)").all(name).map((c) => c.name);
    const rows = db.prepare(`SELECT * FROM ${name} ORDER BY 1`).all();
    if (withEmpty || rows.length > 0) tables[name] = { columns, rows };
  }
  db.close();
  return tables;
}

const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);
const layout = (tables) => Object.entries(tables).map(([name, { columns }]) => [name, columns]);
const completedDays = (tables) =>
  Object.values(tables).map(({ rows }) => rows.filter((row) => row.bucket_start < TODAY));

/** Up to 0.4.0 the daily power was per UTC day. At the meter a day never starts
 * at midnight UTC. */
const hasUtcPowerDays = (tables) => tables.power_1day.rows.some((row) => row.bucket_start % SECONDS_PER_DAY === 0);

const REGISTERS = ["import_t1_wh", "export_t1_wh", "import_t2_wh", "export_t2_wh"];

/** History without raw files can have fewer buckets than `expected`, but none
 * may differ. Only net usage is certain for electricity: 0.1.0 didn't store
 * import and export separately, so those are estimates. An estimate can miss
 * usage, but never add any. */
function checkPrunedHistory(actual, expected) {
  const net = (row) => [row.import_t1_wh - row.export_t1_wh, row.import_t2_wh - row.export_t2_wh];
  for (const [name, { rows }] of Object.entries(expected)) {
    const byStart = new Map(rows.map((row) => [row.bucket_start, row]));
    if (name === "meter_electricity_5min") checkUsage(actual[name].rows, byStart);
    for (const row of actual[name].rows) {
      const wanted = byStart.get(row.bucket_start);
      const waiting = row.bucket_start >= YESTERDAY;
      const equal = name === "meter_electricity_5min" && !waiting ? wanted && same(net(row), net(wanted)) : same(row, wanted);
      check(equal, `${name}: ${JSON.stringify(row)} should be ${JSON.stringify(wanted)}`);
    }
    // From the first day on: its midnight gas capture also closes the hour
    // before it, which the hourly releases never stored.
    const hoursIn = (list) =>
      new Set(list.filter((row) => row.bucket_start >= FIRST_DAY).map((row) => Math.floor(row.bucket_start / SECONDS_PER_HOUR))).size;
    check(hoursIn(actual[name].rows) === hoursIn(rows), `${name} misses hours`);
  }
}

function checkUsage(rows, expectedByStart) {
  rows.slice(1).forEach((row, i) => {
    const previous = rows[i];
    for (const register of REGISTERS) {
      const usage = row[register] - previous[register];
      const real = expectedByStart.get(row.bucket_start)?.[register] - expectedByStart.get(previous.bucket_start)?.[register];
      check(0 <= usage && usage <= real, `${register} goes up by ${usage} at ${row.bucket_start}, the meter by ${real}`);
    }
  });
}

function checkRelease(tag, workDir, rawFiles, expected) {
  const oldBinary = join(RELEASES_DIR, tag);
  const addRawFiles = (dir, days) => days.forEach((day) => cpSync(join(rawFiles, rawFileName(day)), join(dir, rawFileName(day))));

  for (const pruned of [false, true]) {
    const dataDir = join(workDir, `${tag}${pruned ? "-pruned" : ""}`);
    const database = join(dataDir, "aggregates.sqlite3");
    const processed = join(dataDir, "processed");
    mkdirSync(dataDir);
    addRawFiles(dataDir, [FIRST_DAY, FIRST_DAY + SECONDS_PER_DAY]);
    aggregate(oldBinary, dataDir);
    const original = readDatabase(database, { withEmpty: false });
    if (pruned) readdirSync(processed).forEach((file) => rmSync(join(processed, file)));
    addRawFiles(dataDir, [YESTERDAY, TODAY]);

    // What the old release makes of it if it is never upgraded.
    const neverUpgraded = `${dataDir}-never-upgraded`;
    cpSync(dataDir, neverUpgraded, { recursive: true });
    aggregate(oldBinary, neverUpgraded);

    aggregate(NEW_BINARY, dataDir);
    const upgraded = readDatabase(database, { withEmpty: true });
    check(!hasUtcPowerDays(upgraded), "the daily power is still per UTC day");
    check(same(layout(upgraded), layout(expected)), `layout is ${JSON.stringify(layout(upgraded))}`);
    if (pruned) checkPrunedHistory(upgraded, expected);
    else check(same(upgraded, expected), "the upgraded history differs from the raw files");

    aggregate(NEW_BINARY, dataDir);
    const again = readDatabase(database, { withEmpty: true });
    check(same(completedDays(again), completedDays(upgraded)), "a second run changed completed days");

    const backups = readdirSync(dataDir).filter((file) => file.startsWith("aggregates-before-"));
    const outdated = hasUtcPowerDays(original) || !same(layout(original), layout(expected));
    check(backups.length === (outdated ? 1 : 0), `found ${backups.length} backups`);
    if (outdated) {
      // The steps under "Upgrading" in README.md.
      for (const suffix of ["", "-wal", "-shm"]) rmSync(database + suffix, { force: true });
      renameSync(join(dataDir, backups[0]), database);
      check(same(readDatabase(database, { withEmpty: false }), original), "the backup differs from the original");
      renameSync(join(processed, rawFileName(YESTERDAY)), join(dataDir, rawFileName(YESTERDAY)));
      aggregate(oldBinary, dataDir);
      const restored = readDatabase(database, { withEmpty: false });
      const untouched = readDatabase(join(neverUpgraded, "aggregates.sqlite3"), { withEmpty: false });
      check(same(restored, untouched), "going back to the backup loses data");
    }
    console.log(`${tag}: ok ${pruned ? "without" : "with"} archived raw files${outdated ? ", restored too" : ", nothing to upgrade"}`);
  }
}

function main() {
  const tags = execFileSync("git", ["tag", "--list", "v*", "--sort=version:refname"], { encoding: "utf8" }).split("\n").filter(Boolean);
  check(tags.length > 0, "no release tags found; run `git fetch --tags` first");
  mkdirSync(RELEASES_DIR, { recursive: true });
  tags.forEach(buildRelease);

  const workDir = mkdtempSync(join(tmpdir(), "p1-check-upgrade-"));
  try {
    const rawFiles = join(workDir, "raw-files");
    mkdirSync(rawFiles);
    for (let day = FIRST_DAY; day <= TODAY; day += SECONDS_PER_DAY) writeRawFile(rawFiles, day);

    const fresh = join(workDir, "fresh");
    cpSync(rawFiles, fresh, { recursive: true });
    aggregate(NEW_BINARY, fresh);
    const expected = readDatabase(join(fresh, "aggregates.sqlite3"), { withEmpty: true });

    for (const tag of tags) checkRelease(tag, workDir, rawFiles, expected);
  } finally {
    rmSync(workDir, { recursive: true, force: true });
  }
}

main();
