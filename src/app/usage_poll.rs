//! Scheduling for the sidebar account usage feed poller.
//!
//! Fetching and parsing live in `crate::account_usage`; this module owns the
//! single-endpoint cadence, backoff, config reload, and hand-off into `AppState`.

use std::time::Instant;

use super::App;
use crate::account_usage::{self, AccountUsageMeter, FetchError};
use crate::events::AppEvent;

pub(crate) struct Runtime {
    api_url: String,
    enabled: bool,
    generation: u64,
    failures: u32,
    next_at: Instant,
    task: Option<tokio::task::AbortHandle>,
    unavailable_logged: bool,
    announced: bool,
}

impl Runtime {
    pub(super) fn new(enabled: bool, api_url: String) -> Self {
        let now = Instant::now();
        let mut runtime = Self {
            api_url,
            enabled: false,
            generation: 0,
            failures: 0,
            next_at: now,
            task: None,
            unavailable_logged: false,
            announced: false,
        };
        runtime.set_enabled(enabled, now);
        runtime
    }

    fn set_enabled(&mut self, enabled: bool, now: Instant) {
        self.abort_task();
        self.generation = self.generation.wrapping_add(1);
        self.enabled = enabled && !self.api_url.trim().is_empty();
        self.failures = 0;
        self.next_at = now + account_usage::INITIAL_DELAY;
        self.unavailable_logged = false;
        self.announced = false;
    }

    fn abort_task(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.abort_task();
    }
}

impl App {
    /// Applies the config toggle or API URL change. Returns true when the
    /// visible readings changed.
    pub(crate) fn configure_account_usage(&mut self, enabled: bool, api_url: String) -> bool {
        let active = enabled && self.policy.background_updates && !api_url.trim().is_empty();
        if active == self.usage_poll.enabled && api_url == self.usage_poll.api_url {
            return false;
        }
        let url_changed = api_url != self.usage_poll.api_url;
        self.usage_poll.api_url = api_url;
        self.usage_poll.set_enabled(active, Instant::now());
        if (!active || url_changed) && !self.state.account_usage.is_empty() {
            self.state.account_usage.clear();
            self.render_dirty.request_generic();
            self.render_notify.notify_one();
            return true;
        }
        false
    }

    /// Starts a usage API fetch when due. Results arrive as `AppEvent::AccountUsageFetched`.
    pub(crate) fn handle_account_usage_tasks(&mut self, now: Instant) {
        if !self.usage_poll.enabled
            || self.usage_poll.task.is_some()
            || now < self.usage_poll.next_at
        {
            return;
        }
        let generation = self.usage_poll.generation;
        let event_tx = self.event_tx.clone();
        let api_url = self.usage_poll.api_url.clone();
        let task = tokio::spawn(async move {
            let result = account_usage::fetch(&api_url, account_usage::unix_now()).await;
            let _ = event_tx
                .send(AppEvent::AccountUsageFetched { generation, result })
                .await;
        });
        self.usage_poll.task = Some(task.abort_handle());
    }

    pub(super) fn handle_account_usage_fetched(
        &mut self,
        generation: u64,
        result: Result<Vec<AccountUsageMeter>, FetchError>,
    ) -> bool {
        if generation != self.usage_poll.generation {
            return false;
        }
        self.usage_poll.task = None;
        let now = Instant::now();
        let changed = match result {
            Ok(meters) => {
                if self.usage_poll.failures > 0 || !self.usage_poll.announced {
                    tracing::info!(
                        meters = meters.len(),
                        "account usage reading received from usage API"
                    );
                }
                self.usage_poll.announced = true;
                self.usage_poll.failures = 0;
                self.usage_poll.unavailable_logged = false;
                self.usage_poll.next_at = now + account_usage::POLL_INTERVAL;
                self.state.replace_account_usage(meters)
            }
            Err(FetchError::Unavailable(reason)) => {
                self.usage_poll.failures = self.usage_poll.failures.saturating_add(1);
                self.usage_poll.next_at = now + account_usage::BACKOFF_MAX;
                if !self.usage_poll.unavailable_logged {
                    self.usage_poll.unavailable_logged = true;
                    tracing::info!(reason, "account usage polling inactive");
                }
                false
            }
            Err(FetchError::RateLimited { retry_after }) => {
                self.usage_poll.failures = self.usage_poll.failures.saturating_add(1);
                let delay = account_usage::backoff_delay(self.usage_poll.failures)
                    .max(retry_after.unwrap_or_default());
                self.usage_poll.next_at = now + delay;
                tracing::warn!(
                    retry_seconds = delay.as_secs(),
                    "account usage API rate limited"
                );
                false
            }
            Err(FetchError::Failed(reason)) => {
                self.usage_poll.failures = self.usage_poll.failures.saturating_add(1);
                let delay = account_usage::backoff_delay(self.usage_poll.failures);
                self.usage_poll.next_at = now + delay;
                tracing::warn!(
                    reason,
                    retry_seconds = delay.as_secs(),
                    "account usage API poll failed"
                );
                false
            }
        };
        let now_unix = account_usage::unix_now();
        let should_redraw = changed
            || self
                .state
                .account_usage
                .iter()
                .any(|meter| meter.is_stale(now_unix));
        if should_redraw {
            self.render_dirty.request_generic();
            self.render_notify.notify_one();
        }
        changed
    }
}

impl super::AppState {
    /// Replaces stored meters with the latest usage API snapshot.
    pub(crate) fn replace_account_usage(&mut self, meters: Vec<AccountUsageMeter>) -> bool {
        if self.account_usage == meters {
            return false;
        }
        self.account_usage = meters;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account_usage::AccountUsageWindow;
    use crate::app::AppState;

    fn meter(provider: &str, used: f64) -> AccountUsageMeter {
        AccountUsageMeter {
            provider: provider.into(),
            plan_type: None,
            windows: vec![AccountUsageWindow {
                kind: "weekly_all".into(),
                label: Some("week".into()),
                scope_model: None,
                used_percent: used,
                resets_at_unix: None,
                window_minutes: Some(10_080),
                severity: None,
                active: None,
            }],
            budget: None,
            fetched_at_unix: 100,
            stale: false,
        }
    }

    #[test]
    fn replace_account_usage_preserves_api_order_and_deduplicates_unchanged() {
        let mut state = AppState::test_new();
        let initial = vec![meter("claude", 20.0), meter("codex", 10.0)];
        assert!(state.replace_account_usage(initial.clone()));
        assert!(!state.replace_account_usage(initial));
        assert!(state.replace_account_usage(vec![meter("claude", 25.0), meter("codex", 10.0)]));
        assert_eq!(
            state
                .account_usage
                .iter()
                .map(|m| m.provider.as_str())
                .collect::<Vec<_>>(),
            vec!["claude", "codex"]
        );
    }

    #[test]
    fn runtime_respects_enabled_and_empty_url() {
        assert!(!Runtime::new(false, "http://127.0.0.1:7486/v1/usage".into()).enabled);
        assert!(!Runtime::new(true, "   ".into()).enabled);
        assert!(Runtime::new(true, "http://127.0.0.1:7486/v1/usage".into()).enabled);
    }

    #[test]
    fn changing_api_url_clears_cached_meters_and_bumps_generation() {
        let (_tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let mut policy = crate::app::AppPolicy::TEST;
        policy.background_updates = true;
        let mut app = App::new(
            &crate::config::Config::default(),
            policy,
            None,
            rx,
            crate::api::EventHub::default(),
        );
        app.configure_account_usage(true, "http://127.0.0.1:7486/v1/usage".into());
        let old_gen = app.usage_poll.generation;
        app.state.replace_account_usage(vec![meter("claude", 20.0)]);

        assert!(
            app.configure_account_usage(true, "https://vega.taildef9.ts.net:7485/v1/usage".into())
        );
        assert!(app.state.account_usage.is_empty());
        assert_ne!(app.usage_poll.generation, old_gen);

        // Stale result from the old generation is ignored.
        assert!(!app.handle_account_usage_fetched(old_gen, Ok(vec![meter("claude", 40.0)])));
        assert!(app.state.account_usage.is_empty());
    }
}
