//! "Statistics" page.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use deepwork_core::client::{self, Client};
use deepwork_core::model::{enumerate_date_range, format_date_key, last_days, today_key};
use deepwork_core::protocol::{DayStats, SessionRecord, Stats, is_in_range};
use deepwork_core::sync::{JointSession, OtherHistory, combine, join_sessions};

use crate::apps::{self, AppEntry};
use crate::sync::Everyone;
use crate::util::{AsyncFocusGuard, focus_total, icon_button_labeled, plural, spawn, vbox};
use crate::widgets::chart::Bar;
use crate::window::Ctx;

mod export;
mod filters;
pub(crate) mod history;
mod sections;

use filters::FilterBar;
use history::History;

/// The computers whose statistics are on the page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum Whose {
    #[default]
    This,
    All,
    /// By ID.
    Other(String),
}

impl Whose {
    /// Those of them that aren't this one.
    fn others<'a>(&self, everyone: &'a Everyone) -> impl Iterator<Item = &'a OtherHistory> {
        everyone.others.iter().filter(move |other| match self {
            Self::This => false,
            Self::All => true,
            Self::Other(id) => *id == other.computer.id,
        })
    }

    /// What they counted, given the statistics of this one.
    fn stats(&self, here: &Stats, everyone: &Everyone) -> Stats {
        let here = (!matches!(self, Self::Other(_))).then_some(here);
        let others = self.others(everyone).map(|other| &other.history.days);
        combine(&here.into_iter().chain(others).collect::<Vec<_>>())
    }
}

/// What the statistics and sessions on the page are limited to.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Filter {
    whose: Whose,
    block_id: Option<String>,
    start_date: Option<String>,
    end_date: Option<String>,
    query: Option<String>,
}

/// Some of the sessions that fit.
#[derive(Debug, Default)]
struct Page {
    sessions: Vec<JointSession>,
    /// How many fit in all.
    total: usize,
    has_more: bool,
}

impl Filter {
    fn sessions(
        self,
        client: &Client,
        everyone: &Everyone,
        offset: usize,
        limit: usize,
    ) -> client::Result<Page> {
        if self.whose != Whose::This {
            let all = self.all_sessions(client, everyone)?;
            let total = all.len();
            return Ok(Page {
                sessions: all.into_iter().skip(offset).take(limit).collect(),
                total,
                has_more: offset + limit < total,
            });
        }
        let page = client.session_history(
            self.start_date,
            self.end_date,
            self.block_id,
            self.query,
            offset,
            limit,
        )?;
        Ok(Page {
            sessions: page.sessions.into_iter().map(Into::into).collect(),
            total: page.total,
            has_more: page.has_more,
        })
    }

    /// The statistics that fit.
    fn stats(self, client: &Client, everyone: &Everyone) -> client::Result<Stats> {
        if self.whose == Whose::This {
            return client.stats_filtered(400, self.start_date, self.end_date, self.block_id);
        }
        let mut stats = self.whose.stats(&client.stats(400)?, everyone);
        let range = [&self.start_date, &self.end_date].map(|date| date.as_deref());
        stats.retain(|date, _| is_in_range(date, range));
        if let Some(id) = &self.block_id {
            stats.retain(|_, day| day.blocks.contains_key(id));
            let days = stats.values_mut();
            days.for_each(|day| *day = day.project_block(id, true));
        }
        Ok(stats)
    }

    /// Every session that fits, the newest first.
    fn all_sessions(
        self,
        client: &Client,
        everyone: &Everyone,
    ) -> client::Result<Vec<JointSession>> {
        let here = |query| {
            let (start, end) = (self.start_date.clone(), self.end_date.clone());
            client.sessions(start, end, self.block_id.clone(), query)
        };
        let here = match self.whose {
            Whose::This => {
                let here = here(self.query.clone())?.into_iter();
                return Ok(here.map(Into::into).collect());
            }
            // What the user is looking for may be in the note on another computer.
            Whose::All => here(None)?,
            Whose::Other(_) => vec![],
        };
        let others = self.whose.others(everyone);
        let mut all = join_sessions(&everyone.this, here, others);
        all.retain(|joint| self.fits(&joint.session));
        Ok(all)
    }

    fn fits(&self, session: &SessionRecord) -> bool {
        let query = self.query.as_deref().unwrap_or_default().to_lowercase();
        let has = |text: &str| text.to_lowercase().contains(&query);
        let range = [&self.start_date, &self.end_date].map(|date| date.as_deref());
        let block = self.block_id.as_ref();
        block.is_none_or(|id| session.block_id == *id)
            && is_in_range(&today_key(session.start_ts), range)
            && (has(&session.block_name) || has(&session.note))
    }
}

/// Days in a row, and what they're called.
#[derive(Clone, Debug, PartialEq)]
struct DateRange {
    dates: Vec<String>,
    label: String,
    tile_title: String,
    short: String,
}

impl DateRange {
    fn last(days: i64, now: f64) -> Self {
        Self {
            dates: last_days(days, now),
            label: format!("last {days} days"),
            tile_title: format!("LAST {days} DAYS"),
            short: format!("{days}D"),
        }
    }

    fn custom(start: &str, end: &str) -> Result<Self, &'static str> {
        let dates = enumerate_date_range(start, end, 400)?;
        Ok(Self {
            label: format!("{} to {}", dates[0], dates[dates.len() - 1]),
            dates,
            tile_title: "SELECTED RANGE".into(),
            short: "RANGE".into(),
        })
    }
}

/// The statistics of a day, or what of them is about `block`.
fn on_day(stats: &Stats, date: &str, block: Option<&str>) -> DayStats {
    let day = stats.get(date);
    let day = day.map(|day| block.map_or_else(|| day.clone(), |id| day.project_block(id, false)));
    day.unwrap_or_default()
}

/// Days in a row (up to 365) with `goal` minutes of focus time. Today counts
/// once it's reached, and doesn't end the streak before.
fn streak(stats: &Stats, now: f64, block: Option<&str>, goal: u32) -> usize {
    let goal = f64::from(goal.max(1)) * 60.0;
    let reached = |date: &&String| on_day(stats, date, block).focus_seconds >= goal;
    let mut days = last_days(365, now);
    let today = days.pop();
    today.iter().filter(reached).count() + days.iter().rev().take_while(reached).count()
}

/// A day in the chart and the table below it.
struct Day {
    date: String,
    is_today: bool,
    stats: DayStats,
}

impl Day {
    /// The `dates`, with what of `stats` is about `block`.
    fn list(dates: &[String], stats: &Stats, block: Option<&str>, now: f64) -> Vec<Self> {
        let today = today_key(now);
        let day = |date: &String| Self {
            date: date.clone(),
            is_today: *date == today,
            stats: on_day(stats, date, block),
        };
        dates.iter().map(day).collect()
    }

    fn name(&self) -> String {
        if self.is_today {
            "Today".into()
        } else {
            format_date_key(&self.date, "%a")
        }
    }

    fn bar(&self) -> Bar {
        let date = format_date_key(&self.date, "%b %-d");
        Bar {
            date: format!("{}, {date}", self.name()),
            label: if self.is_today { self.name() } else { date },
            hours: self.stats.focus_seconds / 3600.0,
            highlight: self.is_today,
        }
    }

    /// The focus time, and how many websites were blocked if they are counted.
    fn summary(&self, counted: bool) -> String {
        let (focus, sites) = (
            focus_total(self.stats.focus_seconds),
            self.stats.blocked_websites,
        );
        if counted || sites > 0 {
            format!(
                "{focus} · {} blocked",
                plural(sites as usize, "site", "sites")
            )
        } else {
            focus
        }
    }
}

/// The eight most common of what `counts` returns for each day.
fn top(
    days: &[Day],
    counts: impl Fn(&DayStats) -> &std::collections::BTreeMap<String, u32>,
) -> Vec<(String, u32)> {
    let mut sums = std::collections::BTreeMap::<&String, u32>::new();
    for (item, count) in days.iter().flat_map(|day| counts(&day.stats)) {
        let sum = sums.entry(item).or_default();
        *sum = sum.saturating_add(*count);
    }
    let mut items: Vec<_> = sums
        .into_iter()
        .map(|(item, n)| (item.clone(), n))
        .collect();
    items.sort_by_key(|&(_, n)| std::cmp::Reverse(n));
    items.truncate(8);
    items
}

/// What the page shows.
struct View<'a> {
    range: DateRange,
    days: Vec<Day>,
    /// Focus time today, in seconds.
    today: f64,
    streak: usize,
    streak_goal: u32,
    /// Whether blocked websites can be counted on this system, and are.
    countable: bool,
    counted: bool,
    installed: &'a [AppEntry],
}

pub fn build(ctx: &Rc<Ctx>) -> gtk::Widget {
    let header = adw::HeaderBar::new();
    let export = icon_button_labeled(
        "document-save-symbolic",
        "Export",
        "Export statistics as CSV or JSON",
    );
    let refresh = icon_button_labeled("view-refresh-symbolic", "Refresh", "Refresh statistics");
    header.pack_end(&refresh);
    header.pack_end(&export);

    let filters = FilterBar::new(ctx, deepwork_core::now());
    let (tiles, update_tiles) = sections::tiles(ctx);
    let (chart, update_chart) = sections::focus_chart(&refresh);
    let (websites, update_websites) = sections::top_blocked(false, &refresh);
    let (blocked_apps, update_apps) = sections::top_blocked(true, &refresh);
    // The sessions know the names of deleted blocks.
    let history = History::new(
        ctx,
        with!([filters], move |sessions| filters.learn_names(sessions)),
    );
    let content = vbox(24).build();
    append!(
        content; filters.widget, tiles, chart, websites, blocked_apps, history.widget
    );

    let installed: Rc<RefCell<Vec<AppEntry>>> = Rc::default();
    let shown = RefCell::new(None);
    let counted_by = RefCell::new((None, Rc::default()));
    let update = with!([ctx, filters, history, installed], move || {
        let now = deepwork_core::now();
        let everyone = ctx.sync.everyone();
        filters.set_computers(&everyone);
        let whose = filters.whose();
        let source = (ctx.store.stats_version(), everyone, whose);
        let stats: Rc<Stats> = {
            let (known, stats) = &mut *counted_by.borrow_mut();
            if known.as_ref() != Some(&source) {
                *stats = match &source {
                    (_, _, Whose::This) => ctx.store.stats(),
                    (_, everyone, whose) => Rc::new(whose.stats(&ctx.store.stats(), everyone)),
                };
                *known = Some(source.clone());
            }
            stats.clone()
        };
        let status = ctx.store.status().unwrap_or_default();
        let settings = &status.settings;
        let streak_goal = settings.streak_goal_minutes;
        let countable = ctx.store.capabilities().https_filter;
        let counted = countable && (settings.https_filter || status.net.filtering);
        let installed = installed.borrow();

        filters.set_blocks(&status, &stats);
        let (filter, range) = filters.selected(now);
        let today = today_key(now);
        let key = (
            (source.clone(), today.clone(), filter.clone()),
            (streak_goal, countable, counted, installed.len()),
        );
        if shown.replace(Some(key.clone())) == Some(key) {
            return;
        }
        let block = filter.block_id.as_deref();
        let view = View {
            days: Day::list(&range.dates, &stats, block, now),
            range,
            today: on_day(&stats, &today, block).focus_seconds,
            streak: streak(&stats, now, block, streak_goal),
            streak_goal,
            countable,
            counted,
            installed: &installed,
        };
        update_tiles(&view);
        update_chart(&view);
        update_websites(&view);
        update_apps(&view);
        history.show(filter, source.1);
    });
    let update: Rc<dyn Fn()> = Rc::new(update);
    filters.connect_changed(update.clone());
    update();
    ctx.store.subscribe_ui(with!([update], move || update()));
    let page = content.downgrade();
    ctx.sync.connect_changed(with!([update], move || {
        if page.upgrade().is_some() {
            update();
        }
    }));

    // The names and icons of the apps in "Most blocked apps".
    gtk::glib::spawn_future_local(with!([page = content.downgrade()], async move {
        let scanned = gtk::gio::spawn_blocking(apps::scan_installed).await;
        if let (Ok(scanned), Some(_)) = (scanned, page.upgrade()) {
            installed.replace(apps::resolve_installed(scanned));
            update();
        }
    }));

    export.connect_clicked(with!([ctx, filters, history], move |button| {
        let (mut filter, range) = filters.selected(deepwork_core::now());
        filter.query = history.query();
        export::show_dialog(&ctx, filter, range.dates, button);
    }));
    refresh.connect_clicked(with!([ctx], move |button| {
        let focus = AsyncFocusGuard::capture(button);
        button.set_sensitive(false);
        // What the other computers have comes when it's there.
        spawn(with!([ctx], async move { drop(ctx.sync.hurry().await) }));
        gtk::glib::spawn_future_local(with!([button, ctx, history], async move {
            let result = ctx.store.refresh_stats().await;
            button.set_sensitive(true);
            focus.restore();
            match result {
                Ok(()) => {
                    history.refresh();
                    ctx.announce(
                        "Statistics refreshed.",
                        gtk::AccessibleAnnouncementPriority::Medium,
                    );
                }
                Err(e) => ctx.toast_failure("Couldn't refresh statistics.", &e),
            }
        }));
    }));

    crate::pages::page_shell(&content, &header).upcast()
}

#[cfg(test)]
mod tests;
