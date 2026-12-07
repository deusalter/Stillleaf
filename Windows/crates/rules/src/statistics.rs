//! Daily reading time and streaks (`ReadingStatistics.swift`, `DailyTotal`, `StreakSummary`).

use std::collections::HashMap;

use serde::Serialize;
use stillleaf_core::{GoalChange, IntervalDisposition, ReadingInterval, ReadingMode, SwiftDate};

use crate::calendar::{max_date, min_date, ZoneCalendar};

/// One civil day's credited reading time and the minutes goal in force that day.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyTotal {
    pub day: String,
    pub credited_seconds: f64,
    pub manual_seconds: f64,
    pub goal_minutes: f64,
}

impl DailyTotal {
    pub fn qualifies(&self) -> bool {
        self.credited_seconds >= self.goal_minutes * 60.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StreakSummary {
    pub current: i64,
    pub longest: i64,
    pub today_pending: bool,
}

pub struct ReadingStatistics;

impl ReadingStatistics {
    /// `yyyy-MM-dd` in `timezone_id`, or UTC when the zone is unknown.
    pub fn day_key(date: SwiftDate, timezone_id: &str) -> String {
        ZoneCalendar::reporting(timezone_id).day_key(date)
    }

    /// Credited seconds per civil day from the day of `from` through the day of `through`.
    /// Each interval's credited duration is shared between days in proportion to its wall time.
    pub fn daily(
        intervals: &[ReadingInterval],
        goals: &[GoalChange],
        timezone_id: &str,
        from: SwiftDate,
        through: SwiftDate,
    ) -> Vec<DailyTotal> {
        if !(through >= from) {
            return vec![];
        }
        let calendar = ZoneCalendar::reporting(timezone_id);
        let first = calendar.start_of_day(from);
        let last = calendar.start_of_day(through);
        let mut latest_goal_by_day: HashMap<&str, f64> = HashMap::new();
        for goal in goals {
            latest_goal_by_day.insert(&goal.effective_day, goal.minutes);
        }
        let mut goal_days: Vec<&str> = latest_goal_by_day.keys().copied().collect();
        goal_days.sort_unstable();
        let mut output: Vec<DailyTotal> = vec![];
        let mut day_starts: Vec<SwiftDate> = vec![];
        let mut day_start = first;
        let mut active_goal = 20.0;
        let mut goal_index = 0;
        while day_start <= last {
            let next_day = calendar.add_days(day_start, 1);
            let key = calendar.day_key(day_start);
            while goal_index < goal_days.len() && goal_days[goal_index] <= key.as_str() {
                active_goal = latest_goal_by_day
                    .get(goal_days[goal_index])
                    .copied()
                    .unwrap_or(active_goal);
                goal_index += 1;
            }
            day_starts.push(day_start);
            output.push(DailyTotal {
                day: key,
                credited_seconds: 0.0,
                manual_seconds: 0.0,
                goal_minutes: active_goal,
            });
            day_start = next_day;
        }
        if day_starts.is_empty() {
            return output;
        }
        let end_exclusive = calendar.add_days(last, 1);
        for interval in intervals {
            if interval.disposition == IntervalDisposition::Excluded {
                continue;
            }
            let bounded_start = max_date(interval.start, first);
            let bounded_end = min_date(interval.end, end_exclusive);
            let point_inside = interval.start == interval.end
                && interval.start >= first
                && interval.start < end_exclusive;
            if !(bounded_end > bounded_start || point_inside) {
                continue;
            }
            let wall_duration = interval.end.since(interval.start);
            // Boundaries are computed once, including DST-length civil days.
            let lower = day_starts.partition_point(|start| *start <= bounded_start);
            let mut index = lower.saturating_sub(1);
            loop {
                let next_day = day_starts.get(index + 1).copied().unwrap_or(end_exclusive);
                let overlap_start = max_date(interval.start, day_starts[index]);
                let overlap_end = min_date(interval.end, next_day);
                if overlap_end > overlap_start || wall_duration == 0.0 {
                    let share = if wall_duration > 0.0 {
                        interval.duration * overlap_end.since(overlap_start) / wall_duration
                    } else {
                        interval.duration
                    };
                    if interval.disposition == IntervalDisposition::Credited {
                        output[index].credited_seconds += share;
                        if interval.mode == ReadingMode::Manual {
                            output[index].manual_seconds += share;
                        }
                    }
                }
                index += 1;
                if !(index < day_starts.len() && day_starts[index] < bounded_end) {
                    break;
                }
            }
        }
        output
    }

    pub fn streak(days: &[DailyTotal], today: &str) -> StreakSummary {
        let mut ordered: Vec<(&str, bool)> = days
            .iter()
            .map(|d| (d.day.as_str(), d.qualifies()))
            .collect();
        ordered.sort_by(|lhs, rhs| lhs.0.cmp(rhs.0));
        streak_of(&ordered, today)
    }
}

/// The shared streak walk over `(day, qualifies)` pairs already sorted by day.
pub(crate) fn streak_of(ordered: &[(&str, bool)], today: &str) -> StreakSummary {
    let mut longest = 0;
    let mut run = 0;
    for (_, qualifies) in ordered {
        if *qualifies {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    let Some(today_index) = ordered.iter().rposition(|(day, _)| *day == today) else {
        return StreakSummary {
            current: 0,
            longest,
            today_pending: true,
        };
    };
    let today_pending = !ordered[today_index].1;
    let mut cursor = today_index as i64 - i64::from(today_pending);
    let mut current = 0;
    while cursor >= 0 && ordered[cursor as usize].1 {
        current += 1;
        cursor -= 1;
    }
    StreakSummary {
        current,
        longest,
        today_pending,
    }
}
