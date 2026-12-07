//! The Today screen's numbers, computed as the Mac's `HistoryPresentation` does: daily totals over the
//! last year (or since the first reading), today's pages from qualified page evidence, today's goal in
//! its unit, the goal streak, and the yearly books goal.

use serde::Serialize;
use stillleaf_core::{ReadingStore, ReadingStoreError, SwiftDate};
use stillleaf_rules::pages::PageStatistics;
use stillleaf_rules::{
    DailyGoalProgress, DailyTotal, ReadingGoals, ReadingStatistics, StreakSummary, ZoneCalendar,
};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Today {
    day: String,
    credited_seconds: f64,
    pages: i64,
    goal: DailyGoalProgress,
    /// Consecutive days the daily goal was reached; today still counts while it is pending.
    streak: StreakSummary,
    annual_goal: Option<i64>,
    annual_finished: i64,
    /// The last seven days, oldest first, for the week strip.
    week: Vec<DayGoal>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DayGoal {
    day: String,
    reached: bool,
    fraction: f64,
}

pub fn today(
    store: &mut ReadingStore,
    timezone_id: &str,
    now: SwiftDate,
) -> Result<Today, ReadingStoreError> {
    let archive = store.archive()?;
    let intervals = store.effective_intervals()?;
    let calendar = ZoneCalendar::reporting(timezone_id);
    let year_ago = calendar.add_days(now, -365);
    let earliest = intervals
        .iter()
        .map(|i| i.start)
        .fold(year_ago, |a, b| if b < a { b } else { a });
    let days = ReadingStatistics::daily(&intervals, &archive.goals, timezone_id, earliest, now);
    let key = ReadingStatistics::day_key(now, timezone_id);
    let today = days.iter().find(|d| d.day == key);
    let credited_seconds = today.map_or(0.0, |d| d.credited_seconds);

    let page_evidence = PageStatistics::snapshot(&archive.events, &intervals, &archive.merges);
    let page_days = page_evidence.daily(&archive.goals, timezone_id, earliest, now);
    let pages_on = |day: &str| {
        page_days
            .iter()
            .find(|p| p.day == day)
            .map_or(0, |p| p.pages)
    };

    let progress: Vec<(String, DailyGoalProgress)> = days
        .iter()
        .map(|d| {
            let goal =
                ReadingGoals::daily(&d.day, pages_on(&d.day), d.credited_seconds, &archive.goals);
            (d.day.clone(), goal)
        })
        .collect();
    // The Mac's goal streak: a day counts when its goal, in its own unit, was reached.
    let goal_days: Vec<DailyTotal> = progress
        .iter()
        .map(|(day, goal)| DailyTotal {
            day: day.clone(),
            credited_seconds: if goal.reached { 60.0 } else { 0.0 },
            manual_seconds: 0.0,
            goal_minutes: 1.0,
        })
        .collect();
    let streak = ReadingStatistics::streak(&goal_days, &key);
    let goal = ReadingGoals::daily(&key, pages_on(&key), credited_seconds, &archive.goals);

    let week = (0..7)
        .rev()
        .map(|back| {
            let day = ReadingStatistics::day_key(calendar.add_days(now, -back), timezone_id);
            let found = progress.iter().find(|(d, _)| *d == day).map(|(_, g)| g);
            DayGoal {
                reached: found.is_some_and(|g| g.reached),
                fraction: found.map_or(0.0, |g| g.fraction),
                day,
            }
        })
        .collect();

    let year = key
        .get(..4)
        .and_then(|y| y.parse::<i64>().ok())
        .unwrap_or(1970);
    Ok(Today {
        pages: pages_on(&key),
        credited_seconds,
        goal,
        streak,
        annual_goal: ReadingGoals::annual_target(year, &archive.events),
        annual_finished: ReadingGoals::finished_count(
            year,
            timezone_id,
            &archive.books,
            &archive.events,
            &archive.merges,
            now,
        ),
        week,
        day: key,
    })
}
