//! What the coach says: how a session goes, what helps right now, and what to take
//! away from it. The app, notifications, and `deepworkctl` use the same words.

use serde::{Deserialize, Serialize};

use super::insights::{CoachInsights, DayPart};
use super::model::{CoachStatus, CoachVisualState, ContextClassification, PostSessionReview};
use crate::format_duration;

const MINUTE: u64 = 60;
/// A coach suggests a break after this long at the computer…
pub const BREAK_AFTER_SECS: f64 = 60.0 * 60.0;
/// …and again after this long.
pub const BREAK_AGAIN_SECS: f64 = 30.0 * 60.0;
/// Away for this long is a break.
pub const MIN_BREAK_SECS: f64 = 5.0 * 60.0;
/// Then a session is about to end…
pub const LAST_SECS: f64 = 5.0 * 60.0;
/// …if it's at least this long.
pub const MIN_SECS_WITH_LAST: f64 = 25.0 * 60.0;
/// Every so many seconds without a distraction are worth a note.
pub const STREAK_NOTE_SECS: f64 = 25.0 * 60.0;

/// The look on the coach's face.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoachMood {
    /// Going well.
    Happy,
    /// Keeping an eye on it.
    #[default]
    Watching,
    /// Something leads away from the goal.
    Concerned,
    /// Waiting for an answer.
    Asking,
    /// Nobody is there.
    Asleep,
}

/// Something that happened in a session, in the words of the coach.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CoachMoment {
    pub at: f64,
    pub mood: CoachMood,
    pub text: String,
}

/// What the coach says, and maybe what helps.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CoachWords {
    pub mood: CoachMood,
    pub line: String,
    pub tip: Option<String>,
}

impl CoachWords {
    fn new(mood: CoachMood, line: impl Into<String>) -> Self {
        Self {
            mood,
            line: line.into(),
            tip: None,
        }
    }

    fn tip(mut self, tip: impl Into<String>) -> Self {
        self.tip = Some(tip.into());
        self
    }
}

/// "1 minute", "12 minutes"
fn minutes(secs: u64) -> String {
    match (secs / MINUTE).max(1) {
        1 => "1 minute".into(),
        n => format!("{n} minutes"),
    }
}

/// What a distraction is like, as far as the tip against it depends on it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Distraction {
    /// How often it was this website or app in this session.
    pub times: u32,
    /// Seconds at the computer in this session.
    pub active_secs: u64,
    pub since_break_secs: u64,
    pub left_secs: u64,
}

/// What helps against a distraction.
pub fn distraction_tip(distraction: Distraction) -> String {
    let Distraction {
        times,
        active_secs,
        since_break_secs,
        left_secs,
    } = distraction;
    if since_break_secs >= 50 * MINUTE {
        return format!(
            "You haven't had a break for {}. Take a real one: stand up and get something to drink.",
            minutes(since_break_secs)
        );
    }
    if (1..=10 * MINUTE).contains(&left_secs) {
        return format!(
            "Only {} left. This can wait until then.",
            minutes(left_secs)
        );
    }
    match times {
        0 | 1 if active_secs < 10 * MINUTE => {
            "Getting started is the hardest part. Just do the next two minutes.".into()
        }
        0 | 1 => "What's the next small step? Do only that one.".into(),
        2 => "That's the second time. Park it, and it's there for you after the session.".into(),
        _ => format!("That's {times} times now. Close it completely, that makes it easier."),
    }
}

const SWITCHING_TIP: &str = "Pick one window and stay with it for ten minutes.";
const TABS_TIP: &str = "Write down what you're looking for, then open one page for it.";

/// What the coach says when someone switches a lot or opens page after page.
pub fn restless_words(tab_spiral: bool) -> CoachWords {
    let (line, tip) = if tab_spiral {
        ("That's a lot of pages in a short time.", TABS_TIP)
    } else {
        ("You're jumping around a lot.", SWITCHING_TIP)
    };
    CoachWords::new(CoachMood::Concerned, line).tip(tip)
}

fn distraction_of(status: &CoachStatus, now: f64) -> Distraction {
    Distraction {
        times: status.distraction_count,
        active_secs: status.focus_secs + status.drift_secs,
        since_break_secs: status.since_break_secs,
        left_secs: (status.planned_end_at - now).max(0.0) as u64,
    }
}

/// What the coach says about a session right now.
pub fn live_words(status: &CoachStatus, now: f64) -> CoachWords {
    use CoachMood::{Asking, Asleep, Concerned, Happy, Watching};

    if let Some(question) = &status.pending_intervention {
        return CoachWords::new(
            Asking,
            format!(
                "You spent {} on {}. Does it belong to your goal?",
                minutes(status.distraction_secs),
                question.display_label
            ),
        )
        .tip(distraction_tip(distraction_of(status, now)));
    }
    if status.active_classification == ContextClassification::Idle {
        return CoachWords::new(Asleep, "You're away. I'll be here when you're back.");
    }

    let target = status.active_target.as_deref().unwrap_or("this");
    if status.active_classification == ContextClassification::Drift {
        return match status.visual_state {
            CoachVisualState::HardBlocked => CoachWords::new(
                Concerned,
                format!("{target} stays closed until we're done."),
            )
            .tip("Take a deep breath, then do the next small step."),
            CoachVisualState::AmbientDrift | CoachVisualState::Friction => CoachWords::new(
                Concerned,
                format!(
                    "You've been on {target} for {}.",
                    minutes(status.distraction_secs)
                ),
            )
            .tip(distraction_tip(distraction_of(status, now))),
            _ => CoachWords::new(Watching, format!("Just a quick look at {target}?")),
        };
    }
    if let Some(until) = status.snoozed_until.filter(|until| *until > now) {
        let left = minutes((until - now).ceil() as u64 + MINUTE - 1);
        return CoachWords::new(Watching, format!("{left} of {target}, then back to work."));
    }
    if status.visual_state == CoachVisualState::HighSwitching {
        return restless_words(status.tab_spiral);
    }

    let left = status.planned_end_at - now;
    if status.planned_end_at - status.started_at >= MIN_SECS_WITH_LAST
        && (0.0..=LAST_SECS).contains(&left)
    {
        return last_minutes_words(left);
    }
    if status.since_break_secs as f64 >= BREAK_AFTER_SECS {
        return break_words(status.since_break_secs);
    }

    let was_distracted = status.drift_secs > 0;
    match status.focus_streak_secs {
        streak if was_distracted && streak < 2 * MINUTE => {
            CoachWords::new(Happy, "Good, you're back.")
                .tip("It takes a few minutes to get into it again. Stay with it.")
        }
        streak if streak < 2 * MINUTE => CoachWords::new(Happy, "Let's go. I'm with you.")
            .tip("Open what you need, and start with the smallest step."),
        streak if streak < 10 * MINUTE => {
            CoachWords::new(Watching, "You're on it. I'll keep an eye on the rest.")
        }
        streak if streak < 25 * MINUTE => CoachWords::new(
            Happy,
            format!("{} without a distraction. Keep going.", minutes(streak)),
        ),
        streak => CoachWords::new(
            Happy,
            format!("You're in the flow: {} in a row.", minutes(streak)),
        ),
    }
}

/// What the coach says in the last minutes of a session.
pub fn last_minutes_words(left_secs: f64) -> CoachWords {
    let left = minutes(left_secs.max(0.0).ceil() as u64 + MINUTE - 1);
    CoachWords::new(CoachMood::Happy, format!("Almost there: {left} left."))
        .tip("Finish your thought, and note where you'll carry on next time.")
}

/// What the coach says after a long time without a break.
pub fn break_words(since_break_secs: u64) -> CoachWords {
    CoachWords::new(
        CoachMood::Watching,
        format!("{} without a break.", minutes(since_break_secs)),
    )
    .tip("Stand up, drink something, and look out of the window for five minutes.")
}

/// What the coach says to someone who comes back from a break.
pub fn welcome_back_words() -> CoachWords {
    CoachWords::new(CoachMood::Happy, "Welcome back.")
        .tip("Pick up where you stopped, with one small step.")
}

const PREPARING_TIPS: [&str; 5] = [
    "Pick something you can finish in one session. Small goals get done.",
    "Decide on the very first step before you start.",
    "Put your phone where you can't reach it.",
    "Close what you don't need. An empty screen makes it easier.",
    "Get something to drink first, then you won't have to get up.",
];

/// What the coach says before a session. `last` is the latest one.
pub fn greeting(
    insights: Option<&CoachInsights>,
    last: Option<&PostSessionReview>,
    now: f64,
) -> CoachWords {
    let part = DayPart::at(now);
    let hello = match part {
        DayPart::Morning => "Good morning!",
        DayPart::Midday | DayPart::Afternoon => "Hello!",
        DayPart::Evening => "Good evening!",
    };
    let has_just_finished =
        last.is_some_and(|review| (0.0..15.0 * 60.0).contains(&(now - review.ended_at)));
    let line = if has_just_finished {
        "What's next?".to_string()
    } else {
        format!("{hello} What do you want to get done?")
    };
    let tip = has_just_finished
        .then(|| "Take five minutes off before the next one.".to_string())
        .or_else(|| insight_tip(insights?, part, now))
        .unwrap_or_else(|| tip_of_the_day(&PREPARING_TIPS, now).into());
    CoachWords::new(CoachMood::Happy, line).tip(tip)
}

fn tip_of_the_day<'a>(tips: &[&'a str], now: f64) -> &'a str {
    tips[(now / 86_400.0) as usize % tips.len()]
}

/// A tip from what the coach found out about the user. There's a different one
/// every day.
fn insight_tip(insights: &CoachInsights, part: DayPart, now: f64) -> Option<String> {
    let best = insights
        .day_parts
        .iter()
        .max_by(|a, b| a.focus_ratio.total_cmp(&b.focus_ratio))
        .filter(|best| insights.day_parts.len() > 1 && best.part == part)
        .map(|_| {
            "This is your best time of the day. Use it for the hardest part of your work."
                .to_string()
        });
    let entry = insights.top_entries.first().map(|entry| {
        format!(
            "{} is what usually gets you. I'll keep an eye on it.",
            entry.target_key
        )
    });
    let span = insights.focus_span_secs.map(|secs| {
        format!(
            "You usually stay focused for {}. A break after that does you good.",
            minutes(secs)
        )
    });
    let tips: Vec<String> = [best, entry, span].into_iter().flatten().collect();
    let day = (now / 86_400.0) as usize;
    tips.get(day % tips.len().max(1)).cloned()
}

/// What the coach says about a finished session.
pub fn review_words(review: &PostSessionReview) -> CoachWords {
    use CoachMood::{Concerned, Happy, Watching};

    let active = review.focus_secs + review.drift_secs;
    if active < 5 * MINUTE {
        return CoachWords::new(Watching, "That was a short one.")
            .tip("Try again with a smaller goal. That makes it easier to start.");
    }
    let focus = format_duration(review.focus_secs as f64);
    let (mood, line) = match (review.focus_ratio * 100.0).round() as u32 {
        90.. => (Happy, format!("Well done! {focus} of focused work.")),
        75.. => (
            Happy,
            format!("Good work. {focus} of focus, with a few detours."),
        ),
        50.. => (
            Watching,
            format!("That was mixed, but {focus} of focus count."),
        ),
        _ => (
            Concerned,
            format!("That was a hard one. Still, {focus} of focus count."),
        ),
    };
    let top = review
        .top_drift_triggers
        .first()
        .filter(|top| top.drift_secs >= 3 * MINUTE);
    let tip = if let Some(top) = top {
        format!(
            "{} took {}. Next time, block it while you work.",
            top.target_key,
            minutes(top.drift_secs)
        )
    } else if review.peak_switches_per_min >= 8.0 {
        "You switched between windows a lot. Next time, close what you don't need.".into()
    } else if active >= 50 * MINUTE {
        "Take a proper break before the next one, away from the screen.".into()
    } else {
        "Take five minutes off before the next one.".into()
    };
    CoachWords::new(mood, line).tip(tip)
}
