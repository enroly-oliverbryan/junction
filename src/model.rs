//! Normalised items and column assignment. Column mapping lives here and only here.

use serde::{Deserialize, Serialize};

/// A Jira ticket as the dashboard needs it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Ticket {
    pub key: String,
    pub summary: String,
    pub status: String,
    /// Jira's status category: "To Do", "In Progress" or "Done".
    pub status_category: String,
    pub issue_type: Option<String>,
    pub priority: Option<String>,
    pub flagged: bool,
    /// RFC 3339.
    pub updated: Option<String>,
    pub url: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Column {
    NeedsMe,
    Todo,
    Doing,
    Waiting,
    Release,
}

impl Column {
    pub const ALL: [Column; 5] = [Column::NeedsMe, Column::Todo, Column::Doing, Column::Waiting, Column::Release];

    pub fn title(self) -> &'static str {
        match self {
            Column::NeedsMe => "Needs me",
            Column::Todo => "Todo",
            Column::Doing => "Doing",
            Column::Waiting => "Waiting",
            Column::Release => "Release",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Column::NeedsMe => "col-needs-me",
            Column::Todo => "col-todo",
            Column::Doing => "col-doing",
            Column::Waiting => "col-waiting",
            Column::Release => "col-release",
        }
    }
}

/// Where a ticket sits. Statuses are matched by name first (case-insensitive), then by Jira's
/// status category so a new workflow status still lands somewhere sensible.
pub fn column_for(t: &Ticket) -> Column {
    match t.status.to_ascii_lowercase().as_str() {
        "to do" | "backlog" | "idea" | "awaiting discovery" | "awaiting prioritisation" | "selected for development" => {
            Column::Todo
        }
        "in progress" => Column::Doing,
        "code review" | "awaiting testing" | "testing" => Column::Waiting,
        "awaiting release" => Column::Release,
        _ => match t.status_category.as_str() {
            "To Do" => Column::Todo,
            "Done" => Column::Release,
            _ => Column::Doing,
        },
    }
}

/// Done tickets only reach the store when they moved to Done today (the JQL filters the rest);
/// they show dimmed in Release.
pub fn is_done(t: &Ticket) -> bool {
    t.status_category == "Done"
}

/// Tickets for a column, in display order: blocked first, then most recently updated, done last.
pub fn tickets_in(tickets: &[Ticket], col: Column) -> Vec<&Ticket> {
    let mut v: Vec<&Ticket> = tickets.iter().filter(|t| column_for(t) == col).collect();
    v.sort_by(|a, b| {
        (is_done(a), !a.flagged)
            .cmp(&(is_done(b), !b.flagged))
            .then_with(|| b.updated.cmp(&a.updated))
    });
    v
}

#[cfg(test)]
pub fn ticket(key: &str, status: &str, category: &str) -> Ticket {
    Ticket {
        key: key.into(),
        summary: format!("Summary for {key}"),
        status: status.into(),
        status_category: category.into(),
        issue_type: Some("Story".into()),
        priority: Some("Medium".into()),
        flagged: false,
        updated: Some("2026-11-27T10:00:00+00:00".into()),
        url: format!("https://enroly.atlassian.net/browse/{key}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_known_statuses() {
        let cases = [
            ("To Do", "To Do", Column::Todo),
            ("Awaiting discovery", "To Do", Column::Todo),
            ("Awaiting Prioritisation", "In Progress", Column::Todo),
            ("In Progress", "In Progress", Column::Doing),
            ("Code Review", "In Progress", Column::Waiting),
            ("Awaiting Testing", "In Progress", Column::Waiting),
            ("Testing", "In Progress", Column::Waiting),
            ("Awaiting Release", "In Progress", Column::Release),
            ("Released", "Done", Column::Release),
        ];
        for (status, cat, col) in cases {
            assert_eq!(column_for(&ticket("ENROLY-1", status, cat)), col, "{status}");
        }
    }

    #[test]
    fn unknown_statuses_fall_back_to_category() {
        assert_eq!(column_for(&ticket("ENROLY-1", "Blocked by vendor", "In Progress")), Column::Doing);
        assert_eq!(column_for(&ticket("ENROLY-1", "Parked", "To Do")), Column::Todo);
        assert_eq!(column_for(&ticket("ENROLY-1", "Epic Complete", "Done")), Column::Release);
    }

    #[test]
    fn orders_blocked_first_and_done_last() {
        let mut flagged = ticket("ENROLY-2", "Awaiting Release", "In Progress");
        flagged.flagged = true;
        flagged.updated = Some("2026-11-01T00:00:00+00:00".into());
        let done = ticket("ENROLY-3", "Released", "Done");
        let plain = ticket("ENROLY-1", "Awaiting Release", "In Progress");
        let all = [done, plain, flagged];
        let keys: Vec<_> = tickets_in(&all, Column::Release).iter().map(|t| t.key.as_str()).collect();
        assert_eq!(keys, ["ENROLY-2", "ENROLY-1", "ENROLY-3"]);
    }
}
