// Retakes the README images, docs/dashboard.png and docs/usage.png, from a
// simulated sunny day -- never from real meter data. Run it with
// `./run screenshots`, which first builds the dashboard and the binaries.
//
// With a directory (`./run screenshots <dir>`) it leaves docs/ alone and writes
// there, with more views and next to each image a .txt with the page's text and
// the path of every chart line. Do that before and after a change, and
// `diff` the .txt files to see what it did to the dashboard.

import { spawn, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";

const CHROME = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
const WEB_ADDRESS = "127.0.0.1:8099";
const START_TIMEOUT_MS = 10_000;

// Fixed, so usage.png always shows the same date and the same tariff from
// p1-web.example.json. The dashboard can only show today.
const USAGE_DAY = new Date(2026, 5, 18);
const DASHBOARD_UNTIL_HOUR = 17.5;

// Not the meter's zone, so a time that isn't converted to it shows up as a
// difference.
const VIEWER_TIME_ZONE = "America/New_York";

const METER_TIME_ZONE = JSON.parse(readFileSync("frontend/src/meter.json", "utf8")).timeZone;
// Swedish dates are written as YYYY-MM-DD.
const dayFileDate = new Intl.DateTimeFormat("sv-SE", { timeZone: METER_TIME_ZONE });

const STEP_SECONDS = 5;
const SECONDS_PER_DAY = 86_400;

const compareDir = process.argv[2];

// [from hour, to hour, W] on top of the base load.
const APPLIANCES = [
  [6.9, 6.97, 2000], [7.2, 7.26, 1100], [7.75, 7.81, 2000], [10.1, 10.45, 2050],
  [10.45, 11.6, 260], [12.4, 12.5, 1400], [15.3, 15.36, 2000], [17.6, 18.35, 1750],
  [18.35, 18.6, 700], [19.4, 19.75, 1900], [19.75, 20.8, 150], [20.3, 20.36, 2000],
];
// [from hour, to hour, dm3 per hour]: showers, and cooking.
const GAS_USE = [
  [6.95, 7.12, 1900], [7.45, 7.62, 1800], [12.35, 12.5, 350], [17.7, 18.3, 400],
];

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const epoch = (date) => Math.floor(date.getTime() / 1000);
const sumActive = (uses, hour) => uses.reduce((sum, [from, to, amount]) => (from <= hour && hour < to ? sum + amount : sum), 0);

// Seeded (mulberry32), so every run draws the same day.
function seededRandom(seed) {
  return () => {
    seed = (seed + 0x6d2b79f5) | 0;
    let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

function loadW(hour, t) {
  const fridge = Math.floor(t / 1500) % 2 ? 85 : 0;
  const lights = (6.8 <= hour && hour < 8.3 ? 90 : 0) + (17.2 <= hour && hour < 23.2 ? 170 : 0);
  return 95 + fridge + lights + sumActive(APPLIANCES, hour);
}

function solarW(hour) {
  return 5.6 < hour && hour < 21.8 ? 3300 * Math.sin((Math.PI * (hour - 5.6)) / 16.2) ** 1.7 : 0;
}

/** Writes raw day-files, the way p1-logger does, for one local day up to
 * `untilHour`. Starts an hour early: the first bucket needs a previous
 * reading to count from. */
function simulateDay(dataDir, midnight, untilHour, random) {
  const registers = { "E-import-T1": 1234500, "E-import-T2": 2345600, "E-export-T1": 3456700, "E-export-T2": 4567800 };
  let gas = 123456;
  let cloud = 1;
  let cloudTarget = 1;
  const rowsPerDay = new Map();
  const start = epoch(midnight);
  for (let t = start - 3600; t < start + untilHour * 3600; t += STEP_SECONDS) {
    const hour = (((t - start) / 3600) + 24) % 24;
    if (t % 240 === 0) {
      const passing = 12.8 < hour && hour < 15 ? 0.55 : 0.95;
      cloudTarget = [1, 1, 1, 1, 0.97, 0.92, passing][Math.floor(random() * 7)];
    }
    cloud += (cloudTarget - cloud) * 0.05;
    const net = Math.round(loadW(hour, t) + (random() * 12 - 6) - solarW(hour) * cloud);
    const tariff = 7 <= hour && hour < 23 ? "T2" : "T1";
    registers[`E-${net > 0 ? "import" : "export"}-${tariff}`] += (Math.abs(net) * STEP_SECONDS) / 3600;
    gas += (sumActive(GAS_USE, hour) * STEP_SECONDS) / 3600;

    const day = dayFileDate.format(t * 1000);
    if (!rowsPerDay.has(day)) rowsPerDay.set(day, []);
    const rows = rowsPerDay.get(day);
    rows.push(["P-import", t, Math.max(net, 0)], ["P-export", t, Math.max(-net, 0)]);
    for (const [type, value] of Object.entries(registers)) rows.push([type, t, Math.floor(value)]);
    if (t % 300 === 0) rows.push(["G-import", t, Math.floor(gas)]);
  }
  for (const [day, rows] of rowsPerDay) {
    const db = new DatabaseSync(join(dataDir, `${day}.sqlite3`));
    db.exec("CREATE TABLE readings (type TEXT NOT NULL, timestamp INTEGER NOT NULL, value INTEGER NOT NULL)");
    db.exec("CREATE INDEX idx_readings_type_timestamp ON readings (type, timestamp)");
    const insert = db.prepare("INSERT INTO readings VALUES (?, ?, ?)");
    db.exec("BEGIN");
    for (const row of rows) insert.run(...row);
    db.exec("COMMIT");
    db.close();
  }
}

async function waitFor(what, attempt) {
  const deadline = Date.now() + START_TIMEOUT_MS;
  while (Date.now() < deadline) {
    const result = await attempt();
    if (result) return result;
    await sleep(100);
  }
  throw new Error(`timed out waiting for ${what}`);
}

/** Opens a page over Chrome's debugging port and returns `send(method,
 * params)` for it. */
async function openPage(chromePort) {
  const response = await fetch(`http://127.0.0.1:${chromePort}/json/new?about:blank`, { method: "PUT" });
  const socket = new WebSocket((await response.json()).webSocketDebuggerUrl);
  await new Promise((resolve, reject) => {
    socket.onopen = resolve;
    socket.onerror = () => reject(new Error("can't connect to Chrome"));
  });
  const pending = new Map();
  let lastId = 0;
  socket.onmessage = ({ data }) => {
    const { id, result, error } = JSON.parse(data);
    if (!pending.has(id)) return;
    const { resolve, reject } = pending.get(id);
    pending.delete(id);
    if (error) reject(new Error(error.message));
    else resolve(result);
  };
  return (method, params = {}) =>
    new Promise((resolve, reject) => {
      pending.set(++lastId, { resolve, reject });
      socket.send(JSON.stringify({ id: lastId, method, params }));
    });
}

async function screenshot(chromePort, path, { width, height, charts }, file) {
  const send = await openPage(chromePort);
  const evaluate = async (expression) =>
    (await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true })).result.value;
  await send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 2, mobile: false });
  await send("Emulation.setTimezoneOverride", { timezoneId: VIEWER_TIME_ZONE });
  await send("Page.navigate", { url: `http://${WEB_ADDRESS}${path}` });
  await waitFor(`the charts of ${path}`, () => evaluate(`document.querySelectorAll(".recharts-line").length >= ${charts}`));
  // Fonts load late, and Recharts places its labels by their width.
  await evaluate("document.fonts.ready.then(() => true)");
  await sleep(500);
  const { data } = await send("Page.captureScreenshot", { format: "png" });
  writeFileSync(file, Buffer.from(data, "base64"));
  if (compareDir) {
    // Only the app: next to it, Recharts keeps an element to measure labels in,
    // with whichever label came last.
    const content = await evaluate(`[
      document.getElementById("root").innerText,
      ...[...document.querySelectorAll(".recharts-line-curve")].map((line) => line.getAttribute("d")),
    ].join("\\n") + "\\n"`);
    writeFileSync(file.replace(/png$/, "txt"), content);
  }
  console.log(`wrote ${file}`);
}

async function main() {
  if (!existsSync(CHROME)) throw new Error(`Google Chrome not found at ${CHROME}`);
  const workDir = mkdtempSync(join(tmpdir(), "p1-screenshots-"));
  const dataDir = join(workDir, "data");
  const chromeDir = join(workDir, "chrome");
  const children = [];
  try {
    mkdirSync(dataDir);
    const now = new Date();
    const random = seededRandom(1);
    simulateDay(dataDir, USAGE_DAY, 24, random);
    simulateDay(dataDir, new Date(now.getFullYear(), now.getMonth(), now.getDate()), DASHBOARD_UNTIL_HOUR, random);
    const aggregate = spawnSync("target/debug/p1-aggregate", ["--data-dir", dataDir, "-q"], { stdio: "inherit" });
    if (aggregate.status !== 0) throw new Error("p1-aggregate failed");

    const web = spawn(
      "target/debug/p1-web",
      ["--data-dir", dataDir, "--config", "p1-web.example.json", "--bind", WEB_ADDRESS],
      { stdio: ["ignore", "ignore", "inherit"] },
    );
    children.push(web);
    const chrome = spawn(
      CHROME,
      ["--headless=new", "--hide-scrollbars", "--no-first-run", "--remote-debugging-port=0", `--user-data-dir=${chromeDir}`, "about:blank"],
      { stdio: "ignore" },
    );
    children.push(chrome);

    await waitFor("p1-web", async () => {
      // Also catches a port that is taken: another server would answer.
      if (web.exitCode !== null) throw new Error("p1-web stopped");
      return fetch(`http://${WEB_ADDRESS}/`).then((r) => r.ok, () => false);
    });
    const portFile = join(chromeDir, "DevToolsActivePort");
    const chromePort = await waitFor("Chrome", () => existsSync(portFile) && readFileSync(portFile, "utf8").split("\n")[0]);

    const outputDir = compareDir ?? "docs";
    mkdirSync(outputDir, { recursive: true });
    const detail = (metric, period, name) => {
      const path = `/detail/${metric}?period=${period}&anchor=${epoch(USAGE_DAY) + SECONDS_PER_DAY / 2}`;
      return screenshot(chromePort, path, { width: 922, height: 758, charts: 1 }, join(outputDir, `${name}.png`));
    };
    await Promise.all([
      screenshot(chromePort, "/", { width: 1344, height: 434, charts: 3 }, join(outputDir, "dashboard.png")),
      detail("electricity", "day", "usage"),
      ...(compareDir
        ? [
            detail("electricity", "week", "usage-week"),
            detail("electricity", "month", "usage-month"),
            detail("electricity", "year", "usage-year"),
            detail("electricity", "5year", "usage-5year"),
            detail("gas", "day", "gas"),
            detail("power", "day", "power"),
            detail("power", "month", "power-month"),
          ]
        : []),
    ]);
  } finally {
    await Promise.all(
      children.map((child) => {
        if (child.exitCode !== null) return undefined;
        const exited = new Promise((resolve) => child.once("exit", resolve));
        child.kill();
        return exited;
      }),
    );
    rmSync(workDir, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
  }
}

await main();
