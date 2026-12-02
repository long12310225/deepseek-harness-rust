//! Shared team task board and message log.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

/// Task state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskStatus {
    /// Not started.
    Pending,
    /// Being worked.
    InProgress,
    /// Finished.
    Completed,
    /// Needs help.
    Blocked,
}

impl TaskStatus {
    /// Stable string.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
            Self::Blocked => "blocked",
        }
    }
}

/// One board task.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    /// Stable id.
    pub id: String,
    /// Short title.
    pub title: String,
    /// State.
    pub status: TaskStatus,
    /// Optional owner.
    pub assignee: Option<String>,
    /// Append-only notes.
    pub notes: Vec<String>,
    /// Last update in Unix epoch milliseconds.
    pub updated_at: u64,
}

/// One team message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamMessage {
    /// Sender id.
    pub from: String,
    /// Text.
    pub text: String,
    /// Unix epoch milliseconds.
    pub at: u64,
}

/// Shared board.
#[derive(Debug, Default)]
pub struct TeamBoard {
    tasks: BTreeMap<String, Task>,
    messages: Vec<TeamMessage>,
    next_task: u64,
}

impl TeamBoard {
    /// Create an empty board.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a task and return its id.
    pub fn add_task(&mut self, title: impl Into<String>, assignee: Option<String>) -> String {
        self.next_task += 1;
        let id = format!("task-{}", self.next_task);
        let now = now_millis();
        self.tasks.insert(
            id.clone(),
            Task {
                id: id.clone(),
                title: title.into(),
                status: TaskStatus::Pending,
                assignee,
                notes: Vec::new(),
                updated_at: now,
            },
        );
        id
    }

    /// Update one task's status.
    pub fn set_status(&mut self, id: &str, status: TaskStatus) -> Result<(), String> {
        let task = self
            .tasks
            .get_mut(id)
            .ok_or_else(|| format!("unknown task {id}"))?;
        task.status = status;
        task.updated_at = now_millis();
        Ok(())
    }

    /// Assign one task.
    pub fn assign(&mut self, id: &str, assignee: impl Into<String>) -> Result<(), String> {
        let task = self
            .tasks
            .get_mut(id)
            .ok_or_else(|| format!("unknown task {id}"))?;
        task.assignee = Some(assignee.into());
        task.updated_at = now_millis();
        Ok(())
    }

    /// Append a note to one task.
    pub fn note(&mut self, id: &str, note: impl Into<String>) -> Result<(), String> {
        let task = self
            .tasks
            .get_mut(id)
            .ok_or_else(|| format!("unknown task {id}"))?;
        task.notes.push(note.into());
        task.updated_at = now_millis();
        Ok(())
    }

    /// Read one task.
    #[must_use]
    pub fn task(&self, id: &str) -> Option<&Task> {
        self.tasks.get(id)
    }

    /// Tasks in id order.
    #[must_use]
    pub fn tasks(&self) -> Vec<&Task> {
        self.tasks.values().collect()
    }

    /// Append one team message.
    pub fn message(&mut self, from: impl Into<String>, text: impl Into<String>) {
        self.messages.push(TeamMessage {
            from: from.into(),
            text: text.into(),
            at: now_millis(),
        });
    }

    /// Messages in arrival order.
    #[must_use]
    pub fn messages(&self) -> &[TeamMessage] {
        &self.messages
    }
}

fn now_millis() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn board_tracks_tasks_and_messages() {
        let mut board = TeamBoard::new();
        let id = board.add_task("Port fs tools", Some("a1".to_owned()));
        assert_eq!(id, "task-1");
        board
            .set_status(&id, TaskStatus::InProgress)
            .expect("status");
        board.note(&id, "started").expect("note");
        assert_eq!(board.task(&id).unwrap().status, TaskStatus::InProgress);
        assert_eq!(board.task(&id).unwrap().notes, vec!["started"]);
        board.message("a1", "hello");
        assert_eq!(board.messages().len(), 1);
        assert!(board.set_status("missing", TaskStatus::Completed).is_err());
    }
}
