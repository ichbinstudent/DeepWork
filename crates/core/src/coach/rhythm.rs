//! Behavioral rhythm heuristics: context-switching frequency and tab-spiral detection.

use std::collections::{HashSet, VecDeque};

use super::model::{CoachConfig, ContextSource};

#[derive(Debug, Clone)]
struct SwitchRecord {
    ts: f64,
    source: ContextSource,
    domain: Option<String>,
    is_search: bool,
    dwell_secs: f64,
}

/// Snapshot of behavioral inefficiency signals at a point in time.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RhythmSnapshot {
    pub switches_per_min: f64,
    pub high_switching: bool,
    pub tab_spiral: bool,
    pub total_switches: u64,
    pub peak_switches_per_min: f64,
    pub peak_switch_at: Option<f64>,
}

/// Tracks context transitions over a sliding window (default 3 minutes).
#[derive(Debug, Clone)]
pub struct RhythmTracker {
    config: CoachConfig,
    started_at: f64,
    current_key: Option<String>,
    current_source: ContextSource,
    current_domain: Option<String>,
    current_is_search: bool,
    current_entered_at: f64,
    window: VecDeque<SwitchRecord>,
    total_switches: u64,
    peak_switches_per_min: f64,
    peak_switch_at: Option<f64>,
}

impl RhythmTracker {
    pub fn new(started_at: f64, config: CoachConfig) -> Self {
        Self {
            config,
            started_at,
            current_key: None,
            current_source: ContextSource::Desktop,
            current_domain: None,
            current_is_search: false,
            current_entered_at: started_at,
            window: VecDeque::new(),
            total_switches: 0,
            peak_switches_per_min: 0.0,
            peak_switch_at: None,
        }
    }

    /// Observe the currently active context key (e.g. `domain:github.com` or
    /// `app:code`). Transient alt-tab bounces shorter than
    /// `config.switching_bounce_seconds` are ignored so rapid Alt+Tab cycles do
    /// not artificially inflate switch frequency.
    pub fn observe(
        &mut self,
        now: f64,
        context_key: &str,
        source: ContextSource,
        domain: Option<&str>,
        is_search: bool,
    ) -> RhythmSnapshot {
        self.prune(now);
        if context_key.is_empty() {
            return self.snapshot(now);
        }

        match self.current_key.as_deref() {
            None => {
                self.current_key = Some(context_key.to_string());
                self.current_source = source;
                self.current_domain = domain.map(str::to_string);
                self.current_is_search = is_search;
                self.current_entered_at = now;
            }
            Some(prev) if prev == context_key => {
                if is_search {
                    self.current_is_search = true;
                }
            }
            Some(_) => {
                let dwell = (now - self.current_entered_at).max(0.0);
                if dwell >= self.config.switching_bounce_seconds {
                    self.total_switches = self.total_switches.saturating_add(1);
                    self.window.push_back(SwitchRecord {
                        ts: now,
                        source: self.current_source,
                        domain: self.current_domain.take(),
                        is_search: self.current_is_search,
                        dwell_secs: dwell,
                    });
                }
                self.current_key = Some(context_key.to_string());
                self.current_source = source;
                self.current_domain = domain.map(str::to_string);
                self.current_is_search = is_search;
                self.current_entered_at = now;
            }
        }

        let snap = self.snapshot(now);
        if snap.switches_per_min > self.peak_switches_per_min {
            self.peak_switches_per_min = snap.switches_per_min;
            self.peak_switch_at = Some(now);
        }
        RhythmSnapshot {
            peak_switches_per_min: self.peak_switches_per_min,
            peak_switch_at: self.peak_switch_at,
            ..snap
        }
    }

    pub fn snapshot(&mut self, now: f64) -> RhythmSnapshot {
        self.prune(now);
        let elapsed =
            (now - self.started_at).clamp(60.0, self.config.switching_window_seconds.max(60.0));
        let minutes = elapsed / 60.0;
        let switches_per_min = self.window.len() as f64 / minutes;
        let high_switching = switches_per_min >= self.config.high_switching_per_min;
        let tab_spiral = self.detect_tab_spiral();
        RhythmSnapshot {
            switches_per_min,
            high_switching,
            tab_spiral,
            total_switches: self.total_switches,
            peak_switches_per_min: self.peak_switches_per_min,
            peak_switch_at: self.peak_switch_at,
        }
    }

    fn prune(&mut self, now: f64) {
        let cutoff = now - self.config.switching_window_seconds;
        while self.window.front().is_some_and(|r| r.ts < cutoff) {
            self.window.pop_front();
        }
    }

    fn detect_tab_spiral(&self) -> bool {
        let browser_records: Vec<&SwitchRecord> = self
            .window
            .iter()
            .filter(|r| r.source == ContextSource::Browser)
            .collect();
        if browser_records.len() < self.config.tab_spiral_min_domains {
            return false;
        }
        let mut distinct_domains = HashSet::new();
        let mut search_count = 0usize;
        let mut dwells: Vec<f64> = Vec::with_capacity(browser_records.len());
        for rec in &browser_records {
            if let Some(d) = rec.domain.as_deref() {
                distinct_domains.insert(d);
            }
            if rec.is_search {
                search_count += 1;
            }
            dwells.push(rec.dwell_secs);
        }
        let exploration_signals = distinct_domains.len() + search_count;
        if exploration_signals < self.config.tab_spiral_min_domains {
            return false;
        }
        dwells.sort_by(f64::total_cmp);
        let median = dwells[dwells.len() / 2];
        median <= self.config.tab_spiral_max_median_dwell_secs
    }
}
