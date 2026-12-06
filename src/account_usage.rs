//! Account usage sidebar feed client.
//!
//! Fetches pre-collected provider rate-limit windows and spend caps from
//! Memento Mori's read-only HTTP API (`GET /v1/usage`) so Herdr can draw its
//! sidebar footer without touching upstream provider APIs, Keychain items or
//! CLI auth directly.
//!
//! A failed poll keeps the last reading so the sidebar dims it as stale once
//! it outlives the freshness window rather than flashing errors or blanking.

use std::time::Duration;

use serde::Deserialize;
use time::OffsetDateTime;

pub const DEFAULT_API_URL: &str = "https://vega.taildef9.ts.net:7485/v1/usage";
pub const POLL_INTERVAL: Duration = Duration::from_secs(60);
pub const INITIAL_DELAY: Duration = Duration::from_secs(3);
pub const BACKOFF_MAX: Duration = Duration::from_secs(5 * 60);
pub const STALE_AFTER: Duration = Duration::from_secs(15 * 60);

const CONNECT_TIMEOUT_SECS: &str = "5";
const FETCH_TIMEOUT_SECS: &str = "15";
const MAX_RESPONSE_BYTES: usize = 1 << 20;
const RETRY_AFTER_MAX: Duration = Duration::from_secs(24 * 60 * 60);
const SUPPORTED_SCHEMA_VERSION: u32 = 1;

/// One capped spend key and window as reported by the usage API.
#[derive(Debug, Clone, PartialEq)]
pub struct SpendingKey {
    pub label: String,
    /// 1 is the UTC day; longer windows are rolling.
    pub window_days: u16,
    pub spent_usd: f64,
    pub cap_usd: Option<f64>,
    pub denied: bool,
}

/// Spend-cap section for a provider meter (e.g. Bedrock or future cloud spend).
#[derive(Debug, Clone, PartialEq)]
pub struct SpendingBudget {
    pub keys: Vec<SpendingKey>,
    pub data_updated_at_unix: u64,
}

/// One rate-limit window as reported by the usage API.
#[derive(Debug, Clone, PartialEq)]
pub struct AccountUsageWindow {
    pub kind: String,
    pub label: Option<String>,
    pub scope_model: Option<String>,
    pub used_percent: f64,
    pub resets_at_unix: Option<u64>,
    pub window_minutes: Option<u32>,
    pub severity: Option<String>,
    pub active: Option<bool>,
}

/// One provider account's usage reading.
#[derive(Debug, Clone, PartialEq)]
pub struct AccountUsageMeter {
    pub provider: String,
    pub plan_type: Option<String>,
    pub windows: Vec<AccountUsageWindow>,
    pub budget: Option<SpendingBudget>,
    pub fetched_at_unix: u64,
    /// True when the upstream API already flagged this meter stale or unhealthy.
    pub stale: bool,
}

impl AccountUsageMeter {
    pub fn is_stale(&self, now_unix: u64) -> bool {
        self.stale
            || self.fetched_at_unix > now_unix + 60
            || now_unix.saturating_sub(self.fetched_at_unix) > STALE_AFTER.as_secs()
            || self.budget.as_ref().is_some_and(|b| {
                b.data_updated_at_unix > now_unix + 60
                    || now_unix.saturating_sub(b.data_updated_at_unix) > STALE_AFTER.as_secs()
                    || b.data_updated_at_unix / 86_400 != now_unix / 86_400
            })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    /// Polling cannot run with this configuration or environment.
    Unavailable(String),
    /// A transient failure worth retrying with backoff.
    Failed(String),
    /// The API asked for a cooldown before the next request.
    RateLimited { retry_after: Option<Duration> },
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable(reason) | Self::Failed(reason) => f.write_str(reason),
            Self::RateLimited { retry_after } => match retry_after {
                Some(delay) => write!(f, "rate limited; retry after {}s", delay.as_secs()),
                None => f.write_str("rate limited"),
            },
        }
    }
}

pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or_default()
}

pub fn backoff_delay(failures: u32) -> Duration {
    if failures == 0 {
        return POLL_INTERVAL;
    }
    let shift = failures.min(4);
    (POLL_INTERVAL * (1u32 << shift)).min(BACKOFF_MAX)
}

/// Short label for a window: prefers the API-provided label, otherwise falls
/// back to scoped model family, canonical kind or window duration.
pub fn window_label(window: &AccountUsageWindow) -> String {
    if let Some(label) = window
        .label
        .as_deref()
        .map(str::trim)
        .filter(|label| !label.is_empty())
    {
        return label.to_owned();
    }
    if let Some(scope) = window
        .scope_model
        .as_deref()
        .map(str::trim)
        .filter(|scope| !scope.is_empty())
    {
        return scope.to_lowercase();
    }
    match window.kind.as_str() {
        "session" | "five_hour" => return "5h".into(),
        "weekly_all" | "seven_day" => return "week".into(),
        _ => {}
    }
    match window.window_minutes {
        Some(minutes) if minutes % (24 * 60) == 0 && minutes >= 7 * 24 * 60 => {
            let days = minutes / (24 * 60);
            if days == 7 {
                "week".into()
            } else {
                format!("{days}d")
            }
        }
        Some(minutes) if minutes % 60 == 0 => format!("{}h", minutes / 60),
        Some(minutes) => format!("{minutes}m"),
        None => window.kind.clone(),
    }
}

/// Countdown in its largest unit only: `6d`, `3h`, or `19m`.
pub fn format_countdown(seconds: u64) -> String {
    let minutes = seconds / 60;
    let hours = minutes / 60;
    let days = hours / 24;
    if days > 0 {
        format!("{days}d")
    } else if hours > 0 {
        format!("{hours}h")
    } else {
        format!("{}m", minutes.max(1))
    }
}

pub fn remaining_percent(used_percent: f64) -> u8 {
    if !used_percent.is_finite() {
        return 0;
    }
    (100.0 - used_percent).round().clamp(0.0, 100.0) as u8
}

#[derive(Deserialize)]
struct UsageApiResponse {
    schema_version: Option<u32>,
    generated_at_unix: Option<u64>,
    #[serde(default)]
    meters: Vec<UsageApiMeter>,
}

#[derive(Deserialize)]
struct UsageApiMeter {
    provider: Option<String>,
    plan_type: Option<String>,
    fetched_at_unix: Option<u64>,
    #[serde(default)]
    stale: bool,
    status: Option<String>,
    #[serde(default)]
    windows: Vec<UsageApiWindow>,
    budget: Option<UsageApiBudget>,
}

#[derive(Deserialize)]
struct UsageApiWindow {
    #[serde(default)]
    kind: String,
    label: Option<String>,
    scope_model: Option<String>,
    used_percent: Option<f64>,
    resets_at_unix: Option<u64>,
    window_minutes: Option<u32>,
    severity: Option<String>,
    active: Option<bool>,
}

#[derive(Deserialize)]
struct UsageApiBudget {
    data_updated_at_unix: Option<u64>,
    #[serde(default)]
    keys: Vec<UsageApiSpendingKey>,
}

#[derive(Deserialize)]
struct UsageApiSpendingKey {
    label: Option<String>,
    window_days: Option<u16>,
    spent_usd: Option<f64>,
    cap_usd: Option<f64>,
    #[serde(default)]
    denied: bool,
}

fn valid_amount(n: f64) -> bool {
    n.is_finite() && (0.0..=(u64::MAX / 100) as f64).contains(&n)
}

fn non_empty_trimmed(value: Option<String>) -> Option<String> {
    value.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

/// Parses Memento Mori's `GET /v1/usage` JSON body into sidebar meters.
pub fn parse_usage_api(body: &[u8], now_unix: u64) -> Result<Vec<AccountUsageMeter>, String> {
    let parsed: UsageApiResponse =
        serde_json::from_slice(body).map_err(|_| "invalid usage API JSON".to_owned())?;
    if parsed.schema_version != Some(SUPPORTED_SCHEMA_VERSION) {
        return Err(format!(
            "unsupported usage API schema_version {:?}",
            parsed.schema_version
        ));
    }
    let fallback_fetched = parsed.generated_at_unix.unwrap_or(now_unix);
    let mut meters = Vec::with_capacity(parsed.meters.len());
    for meter in parsed.meters {
        let Some(provider) = non_empty_trimmed(meter.provider) else {
            continue;
        };
        let fetched_at_unix = meter.fetched_at_unix.unwrap_or(fallback_fetched);
        let status_unhealthy = meter
            .status
            .as_deref()
            .map(str::trim)
            .is_some_and(|status| !status.is_empty() && status != "ok");
        let stale = meter.stale || status_unhealthy;

        let windows = meter
            .windows
            .into_iter()
            .filter_map(|window| {
                let used = window.used_percent.filter(|v| v.is_finite())?;
                let kind = window.kind.trim().to_owned();
                let label = non_empty_trimmed(window.label);
                if kind.is_empty() && label.is_none() {
                    return None;
                }
                Some(AccountUsageWindow {
                    kind,
                    label,
                    scope_model: non_empty_trimmed(window.scope_model),
                    used_percent: used.clamp(0.0, 100.0),
                    resets_at_unix: window.resets_at_unix.filter(|ts| *ts > 0),
                    window_minutes: window.window_minutes.filter(|m| *m > 0),
                    severity: non_empty_trimmed(window.severity),
                    active: window.active,
                })
            })
            .collect::<Vec<_>>();

        let budget = meter.budget.and_then(|budget| {
            let keys = budget
                .keys
                .into_iter()
                .filter_map(|key| {
                    let label = non_empty_trimmed(key.label)?;
                    let window_days = key.window_days.filter(|d| *d > 0)?;
                    let spent_usd = key.spent_usd.filter(|v| valid_amount(*v))?;
                    let cap_usd = match key.cap_usd {
                        Some(cap) if valid_amount(cap) => Some(cap),
                        Some(_) => return None,
                        None => None,
                    };
                    Some(SpendingKey {
                        label,
                        window_days,
                        spent_usd,
                        cap_usd,
                        denied: key.denied,
                    })
                })
                .collect::<Vec<_>>();
            if keys.is_empty() {
                return None;
            }
            Some(SpendingBudget {
                keys,
                data_updated_at_unix: budget.data_updated_at_unix.unwrap_or(fetched_at_unix),
            })
        });

        if windows.is_empty() && budget.is_none() {
            continue;
        }
        meters.push(AccountUsageMeter {
            provider,
            plan_type: non_empty_trimmed(meter.plan_type),
            windows,
            budget,
            fetched_at_unix,
            stale,
        });
    }
    Ok(meters)
}

fn validate_api_url(api_url: &str) -> Result<&str, FetchError> {
    let trimmed = api_url.trim();
    if trimmed.is_empty() {
        return Err(FetchError::Unavailable(
            "account usage api_url is empty".into(),
        ));
    }
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://"))
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(FetchError::Unavailable(
            "account usage api_url must be a valid http(s) URL".into(),
        ));
    }
    Ok(trimmed)
}

struct HttpResponse {
    status: u16,
    retry_after: Option<Duration>,
    body: Vec<u8>,
}

/// Splits `curl -i` output into the final status, `Retry-After`, and body.
/// Intermediate header blocks (`100 Continue`, redirects) are skipped.
fn parse_http_response(raw: &[u8], now: OffsetDateTime) -> Result<HttpResponse, String> {
    let mut rest = raw;
    loop {
        let header_end = find(rest, b"\r\n\r\n")
            .map(|index| (index, 4))
            .or_else(|| find(rest, b"\n\n").map(|index| (index, 2)))
            .ok_or_else(|| "response carried no header terminator".to_owned())?;
        let (header_bytes, body) = rest.split_at(header_end.0);
        let body = &body[header_end.1..];
        let headers = String::from_utf8_lossy(header_bytes);
        let mut lines = headers.lines();
        let status_line = lines.next().unwrap_or_default();
        let status = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|code| code.parse::<u16>().ok())
            .ok_or_else(|| "response carried no HTTP status".to_owned())?;
        if (100..200).contains(&status) || body.starts_with(b"HTTP/") {
            rest = body;
            continue;
        }
        let retry_after = lines
            .filter_map(|line| line.split_once(':'))
            .find(|(name, _)| name.trim().eq_ignore_ascii_case("retry-after"))
            .and_then(|(_, value)| parse_retry_after(value.trim(), now));
        return Ok(HttpResponse {
            status,
            retry_after,
            body: body.to_vec(),
        });
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn parse_retry_after(value: &str, now: OffsetDateTime) -> Option<Duration> {
    if let Ok(seconds) = value.parse::<u64>() {
        return (seconds > 0 && seconds <= RETRY_AFTER_MAX.as_secs())
            .then(|| Duration::from_secs(seconds));
    }
    let at = OffsetDateTime::parse(value, &time::format_description::well_known::Rfc2822).ok()?;
    let delay = at - now;
    (delay.is_positive() && delay <= RETRY_AFTER_MAX)
        .then(|| Duration::from_secs(delay.whole_seconds().max(0) as u64))
}

pub async fn fetch(api_url: &str, now_unix: u64) -> Result<Vec<AccountUsageMeter>, FetchError> {
    let url = validate_api_url(api_url)?;
    let mut command = tokio::process::Command::from(crate::noninteractive_process::curl_command());
    command
        .args([
            "-sS",
            "-i",
            "--connect-timeout",
            CONNECT_TIMEOUT_SECS,
            "--max-time",
            FETCH_TIMEOUT_SECS,
            "--max-filesize",
            &MAX_RESPONSE_BYTES.to_string(),
            "--",
            url,
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let child = command.spawn().map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            FetchError::Unavailable("curl is not installed".into())
        } else {
            FetchError::Failed(format!("curl failed to start: {err}"))
        }
    })?;
    let output = child
        .wait_with_output()
        .await
        .map_err(|err| FetchError::Failed(format!("curl: {err}")))?;
    if !output.status.success() {
        return Err(FetchError::Failed(format!(
            "curl exited with {}",
            output.status
        )));
    }
    let response = parse_http_response(&output.stdout, OffsetDateTime::now_utc())
        .map_err(FetchError::Failed)?;
    match response.status {
        200 => parse_usage_api(&response.body, now_unix).map_err(FetchError::Failed),
        429 => Err(FetchError::RateLimited {
            retry_after: response.retry_after,
        }),
        status => Err(FetchError::Failed(format!("usage API status {status}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_796_556_500;

    const V1_PAYLOAD: &[u8] = br#"{
        "schema_version": 1,
        "generated_at_unix": 1796556461,
        "host": "vega",
        "meters": [
            {
                "provider": "claude",
                "source": "claude_oauth_usage",
                "source_host": "pollux",
                "plan_type": "max",
                "fetched_at_unix": 1796556400,
                "stale": false,
                "status": "ok",
                "error": null,
                "windows": [
                    {
                        "kind": "weekly_all",
                        "label": "week",
                        "used_percent": 62.5,
                        "remaining_percent": 38,
                        "resets_at_unix": 1796558400,
                        "window_minutes": 10080,
                        "scope_model": null,
                        "severity": "normal",
                        "active": true
                    },
                    {
                        "kind": "weekly_scoped",
                        "label": "fable",
                        "used_percent": 49.0,
                        "remaining_percent": 51,
                        "resets_at_unix": 1796558400,
                        "window_minutes": 10080,
                        "scope_model": "Fable",
                        "severity": "normal",
                        "active": false
                    }
                ],
                "budget": null
            },
            {
                "provider": "gemini",
                "source": "antigravity_usage",
                "source_host": "vega",
                "plan_type": null,
                "fetched_at_unix": 1796556410,
                "stale": false,
                "status": "ok",
                "error": null,
                "windows": [
                    {
                        "kind": "5h",
                        "label": "5h",
                        "used_percent": 3.0,
                        "remaining_percent": 97,
                        "resets_at_unix": 0,
                        "window_minutes": 300
                    }
                ],
                "budget": null
            },
            {
                "provider": "bedrock",
                "source": "bedrock_spend_caps",
                "source_host": "rigel",
                "plan_type": null,
                "fetched_at_unix": 1796556420,
                "stale": false,
                "status": "ok",
                "error": null,
                "windows": [],
                "budget": {
                    "data_updated_at_unix": 1796556400,
                    "keys": [
                        {
                            "label": "dj",
                            "window_days": 1,
                            "spent_usd": 9.79,
                            "cap_usd": 300.0,
                            "denied": false,
                            "editable": false,
                            "revert_to_usd": null,
                            "revert_at_unix": null
                        },
                        {
                            "label": "rob-agents",
                            "window_days": 1,
                            "spent_usd": 5.12,
                            "cap_usd": 300.0,
                            "denied": false,
                            "editable": true,
                            "revert_to_usd": 300.0,
                            "revert_at_unix": 1796600000
                        }
                    ]
                }
            }
        ]
    }"#;

    #[test]
    fn parses_memento_mori_v1_meters_in_order() {
        let meters = parse_usage_api(V1_PAYLOAD, NOW).unwrap();
        let providers: Vec<&str> = meters.iter().map(|m| m.provider.as_str()).collect();
        assert_eq!(providers, ["claude", "gemini", "bedrock"]);

        let claude = &meters[0];
        assert_eq!(claude.plan_type.as_deref(), Some("max"));
        assert!(!claude.is_stale(NOW));
        assert_eq!(claude.windows.len(), 2);
        assert_eq!(window_label(&claude.windows[0]), "week");
        assert_eq!(window_label(&claude.windows[1]), "fable");
        assert_eq!(remaining_percent(claude.windows[0].used_percent), 38);

        let gemini = &meters[1];
        assert_eq!(gemini.windows[0].resets_at_unix, None);

        let bedrock = &meters[2];
        let budget = bedrock.budget.as_ref().unwrap();
        assert_eq!(budget.keys.len(), 2);
        assert_eq!(budget.keys[0].label, "dj");
        assert_eq!(budget.keys[1].label, "rob-agents");
        assert!(!bedrock.is_stale(NOW));
    }

    #[test]
    fn non_ok_status_marks_meter_stale_and_future_provider_passes_through() {
        let body = br#"{
            "schema_version": 1,
            "generated_at_unix": 1796556461,
            "meters": [
                {
                    "provider": "claude",
                    "fetched_at_unix": 1796556460,
                    "stale": false,
                    "status": "auth_expired",
                    "windows": [{"kind": "weekly_all", "used_percent": 50.0, "window_minutes": 10080}]
                },
                {
                    "provider": "google",
                    "fetched_at_unix": 1796556460,
                    "stale": false,
                    "status": "ok",
                    "windows": [],
                    "budget": {
                        "data_updated_at_unix": 1796556460,
                        "keys": [{"label": "vertex", "window_days": 1, "spent_usd": 12.5, "cap_usd": 100.0}]
                    }
                },
                {
                    "provider": "empty_unavailable",
                    "fetched_at_unix": 1796556460,
                    "stale": true,
                    "status": "unavailable",
                    "windows": [],
                    "budget": null
                }
            ]
        }"#;
        let meters = parse_usage_api(body, NOW).unwrap();
        assert_eq!(meters.len(), 2);
        assert_eq!(meters[0].provider, "claude");
        assert!(meters[0].is_stale(NOW));
        assert_eq!(meters[1].provider, "google");
        assert!(!meters[1].is_stale(NOW));
    }

    #[test]
    fn rejects_unsupported_schema_version_and_invalid_json() {
        assert!(parse_usage_api(br#"{"schema_version": 2, "meters": []}"#, NOW).is_err());
        assert!(parse_usage_api(br#"{"meters": []}"#, NOW).is_err());
        assert!(parse_usage_api(b"not json", NOW).is_err());
    }

    #[test]
    fn api_url_validation_rejects_empty_and_non_http_schemes() {
        assert!(matches!(
            validate_api_url(""),
            Err(FetchError::Unavailable(_))
        ));
        assert!(matches!(
            validate_api_url("file:///etc/passwd"),
            Err(FetchError::Unavailable(_))
        ));
        assert!(matches!(
            validate_api_url("https://vega.taildef9.ts.net:7485/v1/usage\n"),
            Ok("https://vega.taildef9.ts.net:7485/v1/usage")
        ));
        assert!(matches!(
            validate_api_url("http://127.0.0.1:7486/v1/usage"),
            Ok("http://127.0.0.1:7486/v1/usage")
        ));
    }

    #[test]
    fn meter_ages_to_stale_after_freshness_window_or_utc_midnight() {
        let meters = parse_usage_api(V1_PAYLOAD, NOW).unwrap();
        let claude = &meters[0];
        assert!(!claude.is_stale(claude.fetched_at_unix + STALE_AFTER.as_secs()));
        assert!(claude.is_stale(claude.fetched_at_unix + STALE_AFTER.as_secs() + 1));

        let bedrock = &meters[2];
        let next_day =
            (bedrock.budget.as_ref().unwrap().data_updated_at_unix / 86_400 + 1) * 86_400;
        assert!(bedrock.is_stale(next_day));
    }

    #[test]
    fn http_response_parser_skips_100_continue_and_reads_retry_after() {
        let raw = b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 429 Too Many Requests\r\nRetry-After: 45\r\n\r\n{}";
        let resp = parse_http_response(raw, OffsetDateTime::UNIX_EPOCH).unwrap();
        assert_eq!(resp.status, 429);
        assert_eq!(resp.retry_after, Some(Duration::from_secs(45)));
        assert_eq!(resp.body, b"{}");
    }

    #[test]
    fn countdown_uses_largest_unit_only() {
        assert_eq!(format_countdown(30), "1m");
        assert_eq!(format_countdown(19 * 60), "19m");
        assert_eq!(format_countdown(3 * 3600 + 40 * 60), "3h");
        assert_eq!(format_countdown(6 * 86_400 + 5 * 3600), "6d");
    }
}
