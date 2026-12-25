//! Short-lived monitor snapshots shared between desktop samples.

use dockspace::MonitorWorkArea;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Outcome of a monitor query, before or after cache fallback.
#[derive(Clone, Debug, PartialEq)]
pub enum MonitorProbeResult {
    /// A successful enumeration. Empty vectors are treated as [`Self::Empty`].
    Available(Vec<MonitorWorkArea>),
    /// Enumeration completed without reporting a display.
    Empty,
    /// Enumeration failed or could not run on the calling thread.
    Unavailable,
}

impl MonitorProbeResult {
    fn validated(self) -> Self {
        match self {
            Self::Available(monitors) if monitors.is_empty() => Self::Empty,
            Self::Available(monitors) if !monitors.iter().all(valid_monitor) => Self::Unavailable,
            result => result,
        }
    }

    pub(crate) fn into_monitors(self) -> Vec<MonitorWorkArea> {
        match self {
            Self::Available(monitors) => monitors,
            Self::Empty | Self::Unavailable => Vec::new(),
        }
    }
}

#[derive(Debug)]
struct MonitorSnapshot {
    at: Instant,
    refresh_seq: u64,
    monitors: Vec<MonitorWorkArea>,
}

#[derive(Debug, Default)]
struct MonitorCacheState {
    snapshot: Option<MonitorSnapshot>,
    epoch: u64,
    refresh_seq: u64,
}

impl MonitorCacheState {
    fn invalidate(&mut self) {
        self.snapshot = None;
        self.epoch = self.epoch.wrapping_add(1);
    }
}

/// Thread-safe monitor cache with a default lifetime of 250 milliseconds.
/// Expired snapshots remain available during transient enumeration failures.
#[derive(Debug)]
pub struct MonitorCache {
    ttl: Duration,
    state: Mutex<MonitorCacheState>,
}

impl Default for MonitorCache {
    fn default() -> Self {
        Self::with_ttl(Duration::from_millis(250))
    }
}

impl MonitorCache {
    /// Creates an empty cache. A zero lifetime probes on every call.
    #[must_use]
    pub fn with_ttl(ttl: Duration) -> Self {
        Self {
            ttl,
            state: Mutex::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, MonitorCacheState> {
        self.state.lock().unwrap_or_else(|poison| {
            let mut state = poison.into_inner();
            state.invalidate();
            self.state.clear_poison();
            state
        })
    }

    /// Discards the snapshot and outstanding refreshes after a display change.
    pub fn invalidate(&self) {
        self.lock().invalidate();
    }

    /// Returns live or cached work areas, or an empty vector if none are trusted.
    #[must_use]
    pub fn get_or_refresh(&self) -> Vec<MonitorWorkArea> {
        if !crate::capabilities().monitor_work_areas {
            return Vec::new();
        }
        self.get_or_refresh_now(|| MonitorProbeResult::Available(crate::monitor_work_areas()))
            .into_monitors()
    }

    /// Browser wasm has no standard monotonic clock. Validate each probe without caching.
    #[must_use]
    pub(crate) fn get_or_refresh_now(
        &self,
        probe: impl FnOnce() -> MonitorProbeResult,
    ) -> MonitorProbeResult {
        #[cfg(all(target_arch = "wasm32", not(target_os = "wasi")))]
        {
            probe().validated()
        }
        #[cfg(any(not(target_arch = "wasm32"), target_os = "wasi"))]
        {
            self.get_or_refresh_with(Instant::now(), probe)
        }
    }

    /// Probes outside the lock on expiry. Failed or empty probes never extend the TTL.
    /// With no trusted fallback, preserves an explicit empty or unavailable result.
    #[must_use]
    pub fn get_or_refresh_with(
        &self,
        now: Instant,
        probe: impl FnOnce() -> MonitorProbeResult,
    ) -> MonitorProbeResult {
        use MonitorProbeResult::{Available, Empty, Unavailable};
        let (epoch, refresh_seq) = {
            let mut state = self.lock();
            if let Some(snapshot) = &state.snapshot
                && now.saturating_duration_since(snapshot.at) < self.ttl
            {
                return Available(snapshot.monitors.clone());
            }
            state.refresh_seq = state
                .refresh_seq
                .checked_add(1)
                .expect("refresh sequence exhausted");
            (state.epoch, state.refresh_seq)
        };
        let result = probe().validated();
        let mut state = self.lock();
        // A later refresh or explicit invalidation wins over a slow probe.
        let failure = match result {
            _ if state.epoch != epoch => Unavailable,
            Available(monitors) => {
                if state
                    .snapshot
                    .as_ref()
                    .is_none_or(|s| now >= s.at && refresh_seq > s.refresh_seq)
                {
                    state.snapshot = Some(MonitorSnapshot {
                        at: now,
                        refresh_seq,
                        monitors: monitors.clone(),
                    });
                    return Available(monitors);
                }
                Unavailable
            }
            Empty => Empty,
            Unavailable => Unavailable,
        };
        state
            .snapshot
            .as_ref()
            .map_or(failure, |s| Available(s.monitors.clone()))
    }
}

fn valid_monitor(monitor: &MonitorWorkArea) -> bool {
    let area = monitor.work_area;
    let bounds = monitor.bounds;
    area.width() > 0.0
        && area.height() > 0.0
        && bounds.contains(area.min())
        && area.max().x() <= bounds.max().x()
        && area.max().y() <= bounds.max().y()
}

#[cfg(test)]
mod tests {
    use super::*;
    use MonitorProbeResult::{Available, Empty, Unavailable};
    use dockspace::{PhysicalRect, ScaleFactor};

    fn sample(width: f64) -> MonitorProbeResult {
        let rect = PhysicalRect::new(-10.0, 0.0, width, 200.0).unwrap();
        Available(vec![MonitorWorkArea::physical(
            rect,
            rect,
            ScaleFactor::ONE,
            true,
        )])
    }

    #[test]
    fn custom_probe_uses_ttl_only_with_a_platform_clock() {
        let cache = MonitorCache::with_ttl(Duration::from_secs(60));
        assert_eq!(cache.get_or_refresh_now(|| sample(0.)), Unavailable);
        assert_eq!(cache.get_or_refresh_now(|| sample(100.)), sample(100.));
        let refreshed = cache.get_or_refresh_now(|| sample(200.));
        if cfg!(all(target_arch = "wasm32", not(target_os = "wasi"))) {
            assert_eq!(refreshed, sample(200.));
        } else {
            assert_eq!(refreshed, sample(100.));
        }
    }

    #[test]
    fn uncached_probe_validation_preserves_empty_and_rejects_invalid_areas() {
        assert_eq!(sample(100.).validated(), sample(100.));
        assert_eq!(sample(0.).validated(), Unavailable);
        assert_eq!(Available(vec![]).validated(), Empty);
        assert_eq!(Unavailable.validated(), Unavailable);
    }

    #[test]
    fn failures_never_populate_or_renew_a_snapshot() {
        let cache = MonitorCache::default();
        let now = Instant::now();
        assert_eq!(cache.get_or_refresh_with(now, || Unavailable), Unavailable);
        assert_eq!(cache.get_or_refresh_with(now, || Available(vec![])), Empty);
        assert_eq!(cache.get_or_refresh_with(now, || sample(0.0)), Unavailable);
        assert_eq!(
            cache.get_or_refresh_with(now, || sample(200.0)),
            sample(200.0)
        );
        let hit = now + Duration::from_millis(249);
        assert_eq!(cache.get_or_refresh_with(hit, || panic!()), sample(200.0));
        let expiry = now + Duration::from_millis(250);
        for failed in [Empty, Unavailable, Available(vec![]), sample(0.0)] {
            assert_eq!(cache.get_or_refresh_with(expiry, || failed), sample(200.0));
        }
        assert_eq!(
            cache.get_or_refresh_with(expiry, || sample(300.0)),
            sample(300.0)
        );
        cache.invalidate();
        assert_eq!(cache.get_or_refresh_with(expiry, || Empty), Empty);
    }

    #[test]
    fn reentrant_refresh_and_invalidation_win_over_slow_probe() {
        let cache = MonitorCache::with_ttl(Duration::ZERO);
        let now = Instant::now();
        let result = cache.get_or_refresh_with(now, || {
            assert!(cache.state.try_lock().is_ok());
            let later = now + Duration::from_millis(1);
            assert_eq!(
                cache.get_or_refresh_with(later, || sample(300.0)),
                sample(300.0)
            );
            sample(200.0)
        });
        assert_eq!(result, sample(300.0));
        assert_eq!(
            cache.get_or_refresh_with(now, || {
                cache.invalidate();
                sample(200.0)
            }),
            Unavailable
        );
    }

    #[test]
    fn reentrant_refresh_at_the_same_instant_wins() {
        let cache = MonitorCache::with_ttl(Duration::ZERO);
        let now = Instant::now();
        let result = cache.get_or_refresh_with(now, || {
            assert_eq!(
                cache.get_or_refresh_with(now, || sample(300.0)),
                sample(300.0)
            );
            sample(200.0)
        });
        assert_eq!(result, sample(300.0));
        assert_eq!(
            cache.get_or_refresh_with(now, || Unavailable),
            sample(300.0)
        );
    }

    #[test]
    fn poison_discards_even_a_fresh_snapshot() {
        let cache = MonitorCache::default();
        let now = Instant::now();
        assert_eq!(
            cache.get_or_refresh_with(now, || sample(200.0)),
            sample(200.0)
        );
        assert!(
            std::panic::catch_unwind(|| {
                let _guard = cache.lock();
                panic!("poison");
            })
            .is_err()
        );
        assert_eq!(cache.get_or_refresh_with(now, || Unavailable), Unavailable);
        assert!(!cache.state.is_poisoned());
        assert_eq!(
            cache.get_or_refresh_with(now, || sample(300.0)),
            sample(300.0)
        );
    }
}
