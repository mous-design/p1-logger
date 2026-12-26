use crate::config::TariffPeriod;
use crate::period::{Period, PeriodBounds};
use crate::queries;
use p1_logger::aggregate::{ElectricityMeterBucket, GasMeterBucket, PowerBucket};
use p1_logger::calendar::Calendar;
use serde::Serialize;
use std::io::Cursor;
use std::path::PathBuf;
use tiny_http::{Header, Response};

#[derive(Serialize)]
struct PowerPoint {
    t: i64,
    min_w: i64,
    avg_w: i64,
    max_w: i64,
}

#[derive(Serialize)]
struct ElectricityPoint {
    t: i64,
    /// Raw register readings at the end of the bucket.
    import_t1_wh: i64,
    export_t1_wh: i64,
    import_t2_wh: i64,
    export_t2_wh: i64,
}

#[derive(Serialize)]
struct GasPoint {
    t: i64,
    import_dm3: i64,
}

#[derive(Serialize)]
struct SeriesResponse<P> {
    metric: &'static str,
    period: &'static str,
    #[serde(flatten)]
    bounds: PeriodBounds,
    /// Only for the cumulative meter registers (electricity, gas) -- see
    /// `queries::MeterSeries`: the register at `start`, outside `points` on
    /// purpose so it can't be mistaken for a plottable bucket. Absent for
    /// power, which has no such thing, and when nothing was recorded before `start`.
    #[serde(skip_serializing_if = "Option::is_none")]
    baseline: Option<P>,
    points: Vec<P>,
}

/// `tariffs` is `null` when none are configured -- the frontend's cue to
/// show no euro amounts at all.
#[derive(Serialize)]
struct TariffsResponse<'a> {
    tariffs: Option<&'a [TariffPeriod]>,
}

#[derive(Serialize)]
struct ErrorResponse<'a> {
    error: &'a str,
}

/// Everything a request handler needs, fixed for p1-web's whole lifetime --
/// one shared value instead of threading each piece through separately.
pub struct AppState {
    pub data_dir: PathBuf,
    pub aggregates_path: PathBuf,
    /// From `--config`; `None` without a config file or without a
    /// `tariffs` key in it.
    pub tariffs: Option<Vec<TariffPeriod>>,
    pub calendar: Calendar,
}

/// Handles `GET /api/series/<metric>?period=...&anchor=...`, `GET /api/current`
/// and `GET /api/tariffs`. `None` if `path` isn't under `/api/` at all -- the
/// caller tries the next candidate handler (static assets) for that case.
///
/// One match on up to 4 path segments (deepest known route, `/api/series/<metric>`,
/// is 3 -- the 4th slot is the "anything left over?" sentinel). Every `api/...`
/// path that doesn't match a known route still resolves to `Some(404)` here
/// rather than `None`, so a typo'd or unknown API path can't leak through to
/// the asset handler's SPA fallback and get served `index.html`.
pub fn handle(state: &AppState, path: &str, query: &str) -> Option<Response<Cursor<Vec<u8>>>> {
    let mut segments = path.trim_start_matches('/').split('/');
    match (segments.next(), segments.next(), segments.next(), segments.next()) {
        (Some("api"), Some("current"), None, None) => Some(handle_current(state)),
        (Some("api"), Some("series"), Some(metric), None) => Some(handle_series(state, metric, query)),
        (Some("api"), Some("tariffs"), None, None) => {
            Some(json_response(TariffsResponse { tariffs: state.tariffs.as_deref() }))
        }
        (Some("api"), ..) => Some(error_response(404, "not found")),
        _ => None,
    }
}

fn get_series_params(calendar: &Calendar, query: &str) -> Result<(Period, PeriodBounds), &'static str> {
    let params = parse_query(query);
    let Some(period) = params.get("period").copied().and_then(Period::parse) else {
        return Err("unknown or missing period");
    };
    let Some(anchor) = params.get("anchor").and_then(|s| s.parse::<i64>().ok()) else {
        return Err("missing or non-numeric anchor");
    };
    let Some(bounds) = period.bounds(calendar, anchor, now()) else {
        return Err("anchor out of range");
    };
    Ok((period, bounds))
}

fn handle_series(state: &AppState, metric: &str, query: &str) -> Response<Cursor<Vec<u8>>> {
    let path = &state.aggregates_path;
    let params = get_series_params(&state.calendar, query);
    match (metric, params) {
        ("power", Ok((period, bounds))) => {
            let result = queries::power(path, period.resolution(), bounds.start, bounds.end);
            let result = result.map(|buckets| (None, buckets.into_iter().map(power_point).collect()));
            series_response("power", period, bounds, result)
        }
        ("electricity", Ok((period, bounds))) => {
            let result = queries::electricity(path, period.meter_resolution(), bounds.start, bounds.end);
            let result = result
                .map(|s| (s.baseline.map(electricity_point), s.buckets.into_iter().map(electricity_point).collect()));
            series_response("electricity", period, bounds, result)
        }
        ("gas", Ok((period, bounds))) => {
            let result = queries::gas(path, period.meter_resolution(), bounds.start, bounds.end);
            let result = result.map(|s| (s.baseline.map(gas_point), s.buckets.into_iter().map(gas_point).collect()));
            series_response("gas", period, bounds, result)
        }
        ("power" | "electricity" | "gas", Err(err)) => error_response(400, err),
        _ => error_response(404, "not found"),
    }
}

/// `result` is `(baseline, points)`, already mapped to the response's point
/// type -- the one place a query failure turns into a logged 500.
fn series_response<P: Serialize>(
    metric: &'static str,
    period: Period,
    bounds: PeriodBounds,
    result: rusqlite::Result<(Option<P>, Vec<P>)>,
) -> Response<Cursor<Vec<u8>>> {
    match result {
        Ok((baseline, points)) => {
            json_response(SeriesResponse { metric, period: period.as_str(), bounds, baseline, points })
        }
        Err(err) => {
            log::error!("{metric} query failed: {err}");
            error_response(500, "query failed")
        }
    }
}

fn power_point(b: PowerBucket) -> PowerPoint {
    PowerPoint { t: b.bucket_start, min_w: b.min_w, avg_w: b.avg_w, max_w: b.max_w }
}

fn electricity_point(b: ElectricityMeterBucket) -> ElectricityPoint {
    ElectricityPoint {
        t: b.bucket_start,
        import_t1_wh: b.import_t1_wh,
        export_t1_wh: b.export_t1_wh,
        import_t2_wh: b.import_t2_wh,
        export_t2_wh: b.export_t2_wh,
    }
}

fn gas_point(b: GasMeterBucket) -> GasPoint {
    GasPoint { t: b.bucket_start, import_dm3: b.import_dm3 }
}

fn handle_current(state: &AppState) -> Response<Cursor<Vec<u8>>> {
    match queries::current(&state.data_dir, state.calendar.date_of(now())) {
        Ok(readings) => json_response(readings),
        Err(err) => {
            log::error!("current query failed: {err}");
            error_response(500, "query failed")
        }
    }
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).expect("system clock before 1970").as_secs()
        as i64
}

/// Simple query-string parser. Since all values are either numeric or enum, we
/// don't need RFC 3986 percent-decoding. Mind you: should that change, start
/// using a proper decoder with correct UTF-8 handling.
fn parse_query(query: &str) -> std::collections::HashMap<&str, &str> {
    query.split('&').filter_map(|pair| pair.split_once('=')).filter(|(key, _)| !key.is_empty()).collect()
}

fn json_response(body: impl Serialize) -> Response<Cursor<Vec<u8>>> {
    let bytes = serde_json::to_vec(&body).expect("response structs always serialize");
    let header = Header::from_bytes(&b"Content-Type"[..], &b"application/json"[..]).expect("static header is valid");
    Response::from_data(bytes).with_header(header)
}

fn error_response(status: u16, message: &str) -> Response<Cursor<Vec<u8>>> {
    json_response(ErrorResponse { error: message }).with_status_code(status)
}
