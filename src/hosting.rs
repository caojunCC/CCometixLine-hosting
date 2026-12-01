//! Claude Hosting: quota and route from the hosting service Claude Code is
//! pointed at.
//!
//! A hosting service relays Claude Code to a subscription account and exposes,
//! next to the Messages API, two read-only endpoints authenticated with the
//! same inference token:
//!
//! - `GET {base}/v1/limits`: the account the token is routed to and that
//!   account's 5-hour/7-day windows, as the service last saw them in the
//!   `anthropic-ratelimit-unified-*` headers of any answer on the account;
//! - `GET {base}/v1/link`: whether the routed runtime answers.
//!
//! Renders never wait for the network: they read the answers cached under
//! `state/hosting/` and, when one is due, start a detached
//! `ccline hosting-refresh <limits|link>` that asks through curl (the token
//! goes to curl on stdin, never on its command line) and stores the answer.
//!
//! The service's windows fill `rate_limits` before the session's first answer,
//! and replace the session's own figures when the service saw a newer answer
//! on the account (someone else using it) than the one the session last
//! reported; `quota.5h`, `quota.7d` and `quota.eta` then work unchanged.
//! Nothing is sent anywhere but the service address Claude Code itself uses.

use crate::config::HostingConfig;
use crate::env::ClaudeSettings;
use crate::input::{Input, Window};
use crate::process::{self, Outcome};
use crate::state::{dir, file_key, read_json, safe_name, swr, write_json};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Where Claude Code takes its credential from, in its own order of use.
const TOKEN_VARS: [&str; 3] = [
    "ANTHROPIC_AUTH_TOKEN",
    "CLAUDE_CODE_OAUTH_TOKEN",
    "ANTHROPIC_API_KEY",
];
/// curl's limit, and the process's.
const CURL_MAX_TIME: &str = "8";
const FETCH_TIMEOUT: Duration = Duration::from_secs(10);
/// Answers older than this are not shown.
const MAX_SHOW_MS: u64 = 6 * 3_600_000;
/// A service without these endpoints is asked again this much later.
const UNSUPPORTED_RETRY_MS: u64 = 3_600_000;
/// Hosts of the official API: the plugin never talks to them.
const OFFICIAL: [&str; 2] = ["anthropic.com", "claude.ai"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resource {
    Limits,
    Link,
}

impl Resource {
    pub fn parse(name: &str) -> Option<Resource> {
        match name {
            "limits" => Some(Resource::Limits),
            "link" => Some(Resource::Link),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Resource::Limits => "limits",
            Resource::Link => "link",
        }
    }

    fn path(self) -> &'static str {
        match self {
            Resource::Limits => "/v1/limits",
            Resource::Link => "/v1/link",
        }
    }
}

// ---- answers ------------------------------------------------------------------------------------------------------

/// `GET /v1/limits`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LimitsAnswer {
    pub route: Option<Route>,
    /// `null` until the service has seen an answer on the account.
    pub limits: Option<Snapshot>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Route {
    pub account_id: Option<String>,
    pub environment_id: Option<String>,
    pub device_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Snapshot {
    /// When the service saw these figures, Unix epoch milliseconds.
    pub observed_at: Option<f64>,
    pub status: Option<String>,
    pub representative_claim: Option<String>,
    /// `5h` and `7d`.
    pub windows: BTreeMap<String, SnapshotWindow>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SnapshotWindow {
    /// Share of the window used, 0..1 (may pass 1).
    pub utilization: Option<f64>,
    /// Unix epoch milliseconds.
    pub resets_at: Option<f64>,
    pub status: Option<String>,
}

/// `GET /v1/link` (only the part read here).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LinkAnswer {
    pub environment_id: Option<String>,
    pub device_id: Option<String>,
    pub runtime: Option<Runtime>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Runtime {
    pub healthy: bool,
    pub error: Option<String>,
}

/// One request's outcome, as cached.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Fetched {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limits: Option<LimitsAnswer>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<LinkAnswer>,
    /// Why there is no answer: `offline`, `token`, `no_route`, `unsupported`
    /// or `error`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Fetched {
    fn failed(code: &str) -> Fetched {
        Fetched {
            error: Some(code.into()),
            ..Fetched::default()
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Stamped {
    at_ms: u64,
    value: Fetched,
}

/// An answer as `curl --write-out '\n%{http_code}'` printed it.
pub fn parse_answer(resource: Resource, stdout: &str) -> Fetched {
    let (body, code) = stdout.rsplit_once('\n').unwrap_or(("", stdout));
    let code: u16 = code.trim().parse().unwrap_or(0);
    match code {
        200 => {
            let parsed = match resource {
                Resource::Limits => serde_json::from_str(body).ok().map(|l| Fetched {
                    limits: Some(l),
                    ..Fetched::default()
                }),
                Resource::Link => serde_json::from_str(body).ok().map(|l| Fetched {
                    link: Some(l),
                    ..Fetched::default()
                }),
            };
            parsed.unwrap_or_else(|| Fetched::failed("error"))
        }
        0 => Fetched::failed("offline"),
        401 | 403 => Fetched::failed("token"),
        404 | 405 => Fetched::failed("unsupported"),
        409 if body.contains("route_unassigned") || body.contains("route_target_missing") => {
            Fetched::failed("no_route")
        }
        _ => Fetched::failed("error"),
    }
}

// ---- the service --------------------------------------------------------------------------------------------------

/// The hosting service and the token Claude Code uses with it.
pub struct Service {
    pub base: String,
    /// Where the token came from (a variable name), for `ccline hosting`.
    pub token_source: String,
    token: String,
}

/// `base` without a trailing slash, if it is an http(s) address that is not
/// the official API and carries no credentials, query or fragment.
pub fn service_base(raw: &str) -> Option<String> {
    let base = raw.trim().trim_end_matches('/');
    let lower = base.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))?;
    let authority = rest.split('/').next().unwrap_or_default();
    if authority.is_empty() || authority.contains('@') || rest.contains('?') || rest.contains('#') {
        return None;
    }
    let host = if authority.starts_with('[') {
        authority
            .split(']')
            .next()
            .unwrap_or_default()
            .trim_start_matches('[')
    } else {
        authority.split(':').next().unwrap_or_default()
    };
    let official = OFFICIAL
        .iter()
        .any(|d| host == *d || host.ends_with(&format!(".{d}")));
    (!host.is_empty() && !official).then(|| base.to_string())
}

impl Service {
    /// The service Claude Code is pointed at: `hosting.base_url`, else
    /// `ANTHROPIC_BASE_URL` from the environment, else from Claude settings'
    /// `env`; and the token from the same places. None when disabled, for the
    /// official API, or when either is missing.
    pub fn detect(config: &HostingConfig, settings: &ClaudeSettings) -> Option<Service> {
        Service::detect_with(config, settings, |k| std::env::var(k).ok())
    }

    pub fn detect_with(
        config: &HostingConfig,
        settings: &ClaudeSettings,
        env: impl Fn(&str) -> Option<String>,
    ) -> Option<Service> {
        if !config.enabled {
            return None;
        }
        let var = |k: &str| {
            env(k)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        let base = config
            .base_url
            .clone()
            .filter(|b| !b.trim().is_empty())
            .or_else(|| var("ANTHROPIC_BASE_URL"))
            .or_else(|| settings.env_var("ANTHROPIC_BASE_URL"))?;
        let base = service_base(&base)?;
        let (token_source, token) = TOKEN_VARS
            .iter()
            .find_map(|k| var(k).map(|t| (k.to_string(), t)))
            .or_else(|| {
                TOKEN_VARS.iter().find_map(|k| {
                    settings
                        .env_var(k)
                        .map(|t| (format!("settings env {k}"), t))
                })
            })?;
        if token.chars().any(char::is_control) {
            return None;
        }
        Some(Service {
            base,
            token_source,
            token,
        })
    }

    fn file(&self, resource: Resource, ext: &str) -> PathBuf {
        let key = file_key(&format!("{}\0{}", self.base, self.token));
        dir()
            .join("hosting")
            .join(format!("{key}.{}.{ext}", resource.name()))
    }

    /// The cached answers for this render; starts a background refresh of
    /// each one that is due.
    pub fn view(&self, config: &HostingConfig, project: Option<&str>, now_ms: u64) -> View {
        crate::state::sometimes(64, || {
            crate::state::sweep(&dir().join("hosting"), Duration::from_secs(7 * 86_400), 256)
        });
        View {
            limits: self.cached(Resource::Limits, config.refresh_secs, project, now_ms),
            link: self.cached(Resource::Link, config.link_refresh_secs, project, now_ms),
        }
    }

    fn cached(
        &self,
        resource: Resource,
        every_secs: u32,
        project: Option<&str>,
        now_ms: u64,
    ) -> Option<Fetched> {
        let stored: Option<Stamped> = read_json(&self.file(resource, "json"));
        let age = stored.as_ref().map(|s| now_ms.saturating_sub(s.at_ms));
        let ttl = match &stored {
            Some(s) if s.value.error.as_deref() == Some("unsupported") => UNSUPPORTED_RETRY_MS,
            _ => u64::from(every_secs.max(10)) * 1000,
        };
        if age.is_none_or(|a| a >= ttl) {
            let lock = self.file(resource, "lock");
            if swr::claim(&lock) {
                let mut args: Vec<&std::ffi::OsStr> =
                    vec!["hosting-refresh".as_ref(), resource.name().as_ref()];
                if let Some(dir) = project {
                    args.push("--project".as_ref());
                    args.push(dir.as_ref());
                }
                swr::spawn(&lock, &args);
            }
        }
        stored
            .filter(|s| now_ms.saturating_sub(s.at_ms) < MAX_SHOW_MS)
            .map(|s| s.value)
    }

    /// Ask the service now, store the answer and release the refresh lock.
    pub fn refresh(&self, resource: Resource) -> Fetched {
        let value = self.fetch(resource);
        let _ = write_json(
            &self.file(resource, "json"),
            &Stamped {
                at_ms: now_ms(),
                value: value.clone(),
            },
        );
        swr::release(&self.file(resource, "lock"));
        value
    }

    fn fetch(&self, resource: Resource) -> Fetched {
        let mut cmd = Command::new("curl");
        cmd.args([
            "-sS",
            "--max-time",
            CURL_MAX_TIME,
            "--proto",
            "=http,https",
            "--max-redirs",
            "0",
            "--config",
            "-",
            "--write-out",
            "\n%{http_code}",
        ]);
        let config = curl_config(&format!("{}{}", self.base, resource.path()), &self.token);
        match process::run(cmd, Some(config.as_bytes()), FETCH_TIMEOUT) {
            Outcome::Exited { stdout, .. } => parse_answer(resource, &stdout),
            Outcome::TimedOut | Outcome::Failed => Fetched::failed("offline"),
        }
    }
}

/// curl options read from stdin, so the token stays off the command line.
pub fn curl_config(url: &str, token: &str) -> String {
    let quote = |v: &str| format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\""));
    format!(
        "url = {}\nheader = {}\nheader = {}\n",
        quote(url),
        quote(&format!("Authorization: Bearer {token}")),
        quote("Accept: application/json"),
    )
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// `ccline hosting-refresh <limits|link> [--project DIR]`, started by renders.
pub fn refresh_command(resource: &str, project: Option<&str>) {
    let Some(resource) = Resource::parse(resource) else {
        return;
    };
    let (config, _) = crate::config::Config::load();
    let settings = ClaudeSettings::load(project);
    if let Some(service) = Service::detect(&config.hosting, &settings) {
        service.refresh(resource);
    }
}

// ---- what renders read --------------------------------------------------------------------------------------------

/// The cached answers a render reads.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct View {
    pub limits: Option<Fetched>,
    pub link: Option<Fetched>,
}

/// How the route stands, worst first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteState {
    TokenInvalid,
    NoRoute,
    RuntimeDown,
    Stopped,
    Offline,
    Ready,
}

impl RouteState {
    pub fn label(self) -> &'static str {
        match self {
            RouteState::TokenInvalid => "token invalid",
            RouteState::NoRoute => "no route",
            RouteState::RuntimeDown => "runtime down",
            RouteState::Stopped => "stopped",
            RouteState::Offline => "offline",
            RouteState::Ready => "ready",
        }
    }
}

impl View {
    pub fn snapshot(&self) -> Option<&Snapshot> {
        self.limits.as_ref()?.limits.as_ref()?.limits.as_ref()
    }

    pub fn route(&self) -> Option<&Route> {
        self.limits.as_ref()?.limits.as_ref()?.route.as_ref()
    }

    /// The route's state; None when the service has no hosting endpoints or
    /// nothing is known yet.
    pub fn route_state(&self) -> Option<RouteState> {
        let error = |f: &Option<Fetched>| f.as_ref().and_then(|f| f.error.clone());
        let (limits, link) = (error(&self.limits), error(&self.link));
        let any = |code: &str| limits.as_deref() == Some(code) || link.as_deref() == Some(code);
        if any("token") {
            return Some(RouteState::TokenInvalid);
        }
        if any("no_route") {
            return Some(RouteState::NoRoute);
        }
        if let Some(runtime) = self
            .link
            .as_ref()
            .and_then(|l| l.link.as_ref()?.runtime.as_ref())
            && !runtime.healthy
        {
            return Some(match runtime.error.as_deref() {
                Some("environment_not_running") => RouteState::Stopped,
                _ => RouteState::RuntimeDown,
            });
        }
        if any("offline") {
            return Some(RouteState::Offline);
        }
        let answered = |f: &Option<Fetched>| f.as_ref().is_some_and(|f| f.error.is_none());
        (answered(&self.limits) || answered(&self.link)).then_some(RouteState::Ready)
    }
}

/// The service's window `name` as Claude Code would report it, unless it has
/// reset by `now` (Unix seconds).
fn service_window(snapshot: &Snapshot, name: &str, now: i64) -> Option<Window> {
    let w = snapshot.windows.get(name)?;
    let used = w.utilization?;
    let resets = (w.resets_at? / 1000.0).round();
    (resets > now as f64).then_some(Window {
        used_percentage: Some((used * 100.0).clamp(0.0, 100.0)),
        resets_at: Some(resets),
    })
}

/// Fill or replace the session's 5-hour/7-day windows with the service's when
/// the session has none, or when the service saw them after `since` (when the
/// session's own figures last changed, Unix seconds). Returns whether it did.
pub fn merge(input: &mut Input, snapshot: &Snapshot, since: i64, now: i64) -> bool {
    let five = service_window(snapshot, "5h", now);
    let seven = service_window(snapshot, "7d", now);
    if five.is_none() && seven.is_none() {
        return false;
    }
    let reported = input
        .rate_limits
        .as_ref()
        .is_some_and(|r| r.five_hour.is_some() || r.seven_day.is_some());
    let observed = snapshot.observed_at.map(|ms| (ms / 1000.0) as i64);
    // The session's own figures stand unless the service saw the account later.
    if reported && observed.is_none_or(|o| o <= since) {
        return false;
    }
    let limits = input.rate_limits.get_or_insert_with(Default::default);
    if five.is_some() {
        limits.five_hour = five;
    }
    if seven.is_some() {
        limits.seven_day = seven;
    }
    true
}

#[derive(Default, PartialEq, Serialize, Deserialize)]
struct Reported {
    h5: Option<f64>,
    h5_reset: Option<f64>,
    d7: Option<f64>,
    d7_reset: Option<f64>,
    since: i64,
}

/// Since when the session has reported its current 5-hour/7-day figures
/// (Unix seconds); `now` when they just changed or the session is unknown.
pub fn reported_since(input: &Input, now: i64) -> i64 {
    let Some(id) = input.session_id.as_deref().and_then(safe_name) else {
        return now;
    };
    let limits = input.rate_limits.as_ref();
    let current = Reported {
        h5: limits.and_then(|r| r.five_hour.as_ref()?.used_percentage),
        h5_reset: limits.and_then(|r| r.five_hour.as_ref()?.resets_at),
        d7: limits.and_then(|r| r.seven_day.as_ref()?.used_percentage),
        d7_reset: limits.and_then(|r| r.seven_day.as_ref()?.resets_at),
        since: 0,
    };
    if current == Reported::default() {
        return now;
    }
    let path = dir().join("hosting").join(format!("session-{id}.json"));
    match read_json::<Reported>(&path) {
        Some(stored) if Reported { since: 0, ..stored } == current => stored.since,
        _ => {
            let _ = write_json(
                &path,
                &Reported {
                    since: now,
                    ..current
                },
            );
            now
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::RateLimits;

    fn settings(json: &str) -> ClaudeSettings {
        ClaudeSettings::from_values(vec![serde_json::from_str(json).unwrap()])
    }

    #[test]
    fn finds_the_service_and_token_like_claude_code() {
        let config = HostingConfig::default();
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| v.to_string())
            }
        };
        let none = settings("{}");
        // The managed client moves its token into CLAUDE_CODE_OAUTH_TOKEN.
        let s = Service::detect_with(
            &config,
            &none,
            env(&[
                ("ANTHROPIC_BASE_URL", "https://svc.example/"),
                ("CLAUDE_CODE_OAUTH_TOKEN", "tok"),
            ]),
        )
        .unwrap();
        assert_eq!(
            (s.base.as_str(), s.token_source.as_str()),
            ("https://svc.example", "CLAUDE_CODE_OAUTH_TOKEN")
        );
        // Claude settings' env when the variables are absent.
        let from_settings = settings(
            r#"{"env": {"ANTHROPIC_BASE_URL": "http://127.0.0.1:8787", "ANTHROPIC_AUTH_TOKEN": "tok"}}"#,
        );
        let s = Service::detect_with(&config, &from_settings, env(&[])).unwrap();
        assert_eq!(
            (s.base.as_str(), s.token_source.as_str()),
            ("http://127.0.0.1:8787", "settings env ANTHROPIC_AUTH_TOKEN")
        );
        // Never the official API, nothing without a token, nothing when disabled.
        assert!(
            Service::detect_with(
                &config,
                &none,
                env(&[
                    ("ANTHROPIC_BASE_URL", "https://api.anthropic.com"),
                    ("ANTHROPIC_AUTH_TOKEN", "t")
                ])
            )
            .is_none()
        );
        assert!(
            Service::detect_with(
                &config,
                &none,
                env(&[("ANTHROPIC_BASE_URL", "https://svc.example")])
            )
            .is_none()
        );
        let off = HostingConfig {
            enabled: false,
            ..HostingConfig::default()
        };
        assert!(Service::detect_with(&off, &from_settings, env(&[])).is_none());
        // An explicit address wins.
        let pinned = HostingConfig {
            base_url: Some("https://pinned.example".into()),
            ..HostingConfig::default()
        };
        assert_eq!(
            Service::detect_with(&pinned, &from_settings, env(&[]))
                .unwrap()
                .base,
            "https://pinned.example"
        );
    }

    #[test]
    fn accepts_only_plain_http_addresses_off_the_official_api() {
        assert_eq!(
            service_base("https://svc.example/base/").as_deref(),
            Some("https://svc.example/base")
        );
        assert_eq!(
            service_base("http://[::1]:8787").as_deref(),
            Some("http://[::1]:8787")
        );
        for bad in [
            "https://api.anthropic.com",
            "https://x.claude.ai",
            "ftp://svc",
            "https://u:p@svc.example",
            "https://svc.example/?a=1",
            "svc.example",
        ] {
            assert!(service_base(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn keeps_the_token_off_the_command_line_and_quotes_it() {
        let config = curl_config("https://svc.example/v1/limits", "a\"b\\c");
        assert_eq!(
            config,
            "url = \"https://svc.example/v1/limits\"\nheader = \"Authorization: Bearer a\\\"b\\\\c\"\nheader = \"Accept: application/json\"\n"
        );
    }

    #[test]
    fn reads_answers_and_errors() {
        let ok = parse_answer(
            Resource::Limits,
            "{\"route\":{\"accountId\":\"acc-a\"},\"limits\":{\"observedAt\":1000,\"windows\":{\"5h\":{\"utilization\":0.42,\"resetsAt\":9000000}}}}\n200",
        );
        let answer = ok.limits.unwrap();
        assert_eq!(answer.route.unwrap().account_id.as_deref(), Some("acc-a"));
        assert_eq!(answer.limits.unwrap().windows["5h"].utilization, Some(0.42));
        let link = parse_answer(
            Resource::Link,
            "{\"runtime\":{\"healthy\":false,\"error\":\"environment_not_running\"}}\n200",
        );
        assert_eq!(
            link.link.unwrap().runtime.unwrap().error.as_deref(),
            Some("environment_not_running")
        );
        for (out, code) in [
            ("\n000", "offline"),
            ("{}\n401", "token"),
            ("{}\n404", "unsupported"),
            (
                "{\"error\":{\"message\":\"route_unassigned\"}}\n409",
                "no_route",
            ),
            ("x\n500", "error"),
            ("not json\n200", "error"),
        ] {
            assert_eq!(
                parse_answer(Resource::Limits, out).error.as_deref(),
                Some(code),
                "{out}"
            );
        }
    }

    fn snapshot(observed_s: i64, now: i64) -> Snapshot {
        serde_json::from_value(serde_json::json!({
            "observedAt": observed_s as f64 * 1000.0,
            "windows": {"5h": {"utilization": 0.42, "resetsAt": (now + 3600) as f64 * 1000.0},
                        "7d": {"utilization": 0.13, "resetsAt": (now + 86400) as f64 * 1000.0}}
        }))
        .unwrap()
    }

    #[test]
    fn fills_windows_before_the_first_answer_and_prefers_the_newer_source() {
        let now = 1_800_000_000;
        // No figures from Claude Code yet: the service's.
        let mut input = Input::default();
        assert!(merge(&mut input, &snapshot(now - 600, now), now, now));
        let rl = input.rate_limits.as_ref().unwrap();
        assert_eq!(rl.five_hour.as_ref().unwrap().used_percentage, Some(42.0));
        assert_eq!(
            rl.seven_day.as_ref().unwrap().resets_at,
            Some((now + 86400) as f64)
        );

        // The session reported figures at now-60; the service saw older ones: keep the session's.
        let reported = || Input {
            rate_limits: Some(RateLimits {
                five_hour: Some(Window {
                    used_percentage: Some(50.0),
                    resets_at: Some((now + 3600) as f64),
                }),
                ..RateLimits::default()
            }),
            ..Input::default()
        };
        let mut kept = reported();
        assert!(!merge(&mut kept, &snapshot(now - 600, now), now - 60, now));
        assert_eq!(
            kept.rate_limits.unwrap().five_hour.unwrap().used_percentage,
            Some(50.0)
        );
        // The service saw a later answer on the account: take it.
        let mut newer = reported();
        assert!(merge(&mut newer, &snapshot(now - 10, now), now - 60, now));
        assert_eq!(
            newer
                .rate_limits
                .unwrap()
                .five_hour
                .unwrap()
                .used_percentage,
            Some(42.0)
        );
        // Windows that reset already are not used.
        let mut stale = Input::default();
        assert!(!merge(
            &mut stale,
            &snapshot(now - 10, now - 90_000),
            now,
            now
        ));
        assert!(stale.rate_limits.is_none());
    }

    #[test]
    fn route_state_is_the_worst_known() {
        let fetched = |error: Option<&str>| {
            Some(Fetched {
                error: error.map(Into::into),
                ..Fetched::default()
            })
        };
        let link = |healthy: bool, error: Option<&str>| {
            Some(Fetched {
                link: Some(LinkAnswer {
                    runtime: Some(Runtime {
                        healthy,
                        error: error.map(Into::into),
                    }),
                    ..LinkAnswer::default()
                }),
                ..Fetched::default()
            })
        };
        let view = |limits, link| View { limits, link };
        assert_eq!(view(None, None).route_state(), None);
        assert_eq!(
            view(fetched(Some("unsupported")), fetched(Some("unsupported"))).route_state(),
            None
        );
        assert_eq!(
            view(fetched(None), link(true, None)).route_state(),
            Some(RouteState::Ready)
        );
        assert_eq!(
            view(fetched(None), link(false, Some("environment_not_running"))).route_state(),
            Some(RouteState::Stopped)
        );
        assert_eq!(
            view(fetched(None), link(false, Some("runtime_unreachable"))).route_state(),
            Some(RouteState::RuntimeDown)
        );
        assert_eq!(
            view(fetched(Some("no_route")), link(true, None)).route_state(),
            Some(RouteState::NoRoute)
        );
        assert_eq!(
            view(fetched(Some("offline")), None).route_state(),
            Some(RouteState::Offline)
        );
        assert_eq!(
            view(fetched(Some("token")), link(false, None)).route_state(),
            Some(RouteState::TokenInvalid)
        );
    }
}
