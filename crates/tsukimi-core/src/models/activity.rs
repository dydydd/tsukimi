//! Activity log and scheduled tasks.

use chrono::{
    DateTime,
    Utc,
};
use serde::{
    Deserialize,
    Serialize,
};

/// One entry of the server activity log.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub struct ActivityLog {
    #[serde(rename = "Name", default)]
    pub name: String,
    #[serde(rename = "Date", default)]
    pub date: DateTime<Utc>,
}

/// The name the client uses for [`ActivityLog`].
pub type ActivityLogEntry = ActivityLog;

/// Response of `System/ActivityLog/Entries`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub struct ActivityLogs {
    #[serde(rename = "Items", default)]
    pub items: Vec<ActivityLog>,
}

/// The name the client uses for [`ActivityLogs`].
pub type ActivityLogResponse = ActivityLogs;

/// An entry of `ScheduledTasks`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub struct ScheduledTask {
    #[serde(rename = "Name", default)]
    pub name: String,
    #[serde(rename = "State", default)]
    pub state: String,
    #[serde(rename = "Id", default)]
    pub id: String,
    #[serde(rename = "LastExecutionResult", default)]
    pub last_execution_result: Option<LastExecutionResult>,
    #[serde(rename = "Description", default)]
    pub description: String,
}

/// How the previous run of a task ended.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
pub struct LastExecutionResult {
    #[serde(rename = "StartTimeUtc", default)]
    pub start_time_utc: DateTime<Utc>,
    #[serde(rename = "EndTimeUtc", default)]
    pub end_time_utc: DateTime<Utc>,
    #[serde(rename = "Status", default)]
    pub status: String,
}
