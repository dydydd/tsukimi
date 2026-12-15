//! Server administration: info, activity log, scheduled tasks, shutdown.
//!
//! Every one of these needs an administrator token; a non-admin gets `403`,
//! which the transport maps to [`crate::Error::NotAuthenticated`]. Callers that
//! render an admin panel should therefore probe [`JellyfinClient::current_user`]'s
//! policy bit first rather than showing buttons that always fail.

use crate::{
    error::Result,
    models::{
        ActivityLogs,
        ScheduledTask,
        ServerInfo,
    },
};

use super::jellyfin::{
    JellyfinClient,
    QueryPairs,
};

/// Server identity and lifecycle.
impl JellyfinClient {
    /// `GET System/Info` — needs an authenticated session.
    pub async fn server_info(&self) -> Result<ServerInfo> {
        self.get("System/Info", &[]).await
    }

    /// `POST System/Shutdown`. Returns once the server has accepted the request;
    /// it may already have dropped the connection by the time this resolves, so
    /// an error here does not mean the shutdown failed.
    pub async fn shutdown(&self) -> Result<()> {
        self.post_empty(
            "System/Shutdown",
            &QueryPairs::new(),
            &serde_json::json!({}),
        )
        .await
    }

    /// `POST System/Restart`, with the same caveat as [`Self::shutdown`].
    pub async fn restart(&self) -> Result<()> {
        self.post_empty("System/Restart", &QueryPairs::new(), &serde_json::json!({}))
            .await
    }
}

/// Activity log and scheduled tasks.
impl JellyfinClient {
    /// `GET System/ActivityLog/Entries`.
    ///
    /// `has_user_id` restricts the log to actions attributable to a user, which
    /// the dashboard uses to hide system-internal noise.
    pub async fn activity_log(&self, has_user_id: bool) -> Result<ActivityLogs> {
        let query = QueryPairs::new()
            .push("Limit", "15")
            .push("StartIndex", "0")
            .push("hasUserId", has_user_id.to_string());
        self.get_params("System/ActivityLog/Entries", &query).await
    }

    /// The same log, paged, for a scrollable view.
    pub async fn activity_log_page(
        &self, start_index: u32, limit: u32, has_user_id: bool,
    ) -> Result<ActivityLogs> {
        let query = QueryPairs::new()
            .push("Limit", limit.to_string())
            .push("StartIndex", start_index.to_string())
            .push("hasUserId", has_user_id.to_string());
        self.get_params("System/ActivityLog/Entries", &query).await
    }

    /// `GET ScheduledTasks`.
    pub async fn scheduled_tasks(&self) -> Result<Vec<ScheduledTask>> {
        self.get("ScheduledTasks", &[]).await
    }

    /// `POST ScheduledTasks/Running/{id}` — starts a task.
    pub async fn run_scheduled_task(&self, id: &str) -> Result<()> {
        let path = format!("ScheduledTasks/Running/{id}");
        self.post_empty(&path, &QueryPairs::new(), &serde_json::json!({}))
            .await
    }

    /// `DELETE ScheduledTasks/Running/{id}` — cancels a running task.
    pub async fn stop_scheduled_task(&self, id: &str) -> Result<()> {
        let path = format!("ScheduledTasks/Running/{id}");
        self.delete(&path, &QueryPairs::new()).await
    }
}

/// Library maintenance.
impl JellyfinClient {
    /// `POST Items/{id}/Refresh` with the default (incremental) modes.
    pub async fn refresh_item(&self, id: &str) -> Result<()> {
        let path = format!("Items/{id}/Refresh");
        let query = QueryPairs::new()
            .push("Recursive", "true")
            .push("ImageRefreshMode", "Default")
            .push("MetadataRefreshMode", "Default")
            .push("ReplaceAllImages", "false")
            .push("ReplaceAllMetadata", "false");
        self.post_empty(&path, &query, &serde_json::json!({})).await
    }

    /// `POST Items/{id}/Refresh` with a full replacement, optionally discarding
    /// images and/or metadata the server already has.
    pub async fn full_refresh_item(
        &self, id: &str, replace_images: bool, replace_metadata: bool,
    ) -> Result<()> {
        let path = format!("Items/{id}/Refresh");
        let query = QueryPairs::new()
            .push("Recursive", "true")
            .push("ImageRefreshMode", "FullRefresh")
            .push("MetadataRefreshMode", "FullRefresh")
            .push("ReplaceAllImages", replace_images.to_string())
            .push("ReplaceAllMetadata", replace_metadata.to_string());
        self.post_empty(&path, &query, &serde_json::json!({})).await
    }

    /// `POST Items/Delete?Ids=…` — one or more comma-separated ids.
    pub async fn delete_items(&self, ids: &str) -> Result<()> {
        let query = QueryPairs::new().push("Ids", ids);
        self.post_empty("Items/Delete", &query, &serde_json::json!({}))
            .await
    }

    /// `POST items/metadata/reset`. The lower-case path segment is the server's.
    pub async fn reset_metadata(&self, ids: &str) -> Result<()> {
        self.post_empty(
            "items/metadata/reset",
            &QueryPairs::new(),
            &serde_json::json!({ "Ids": ids }),
        )
        .await
    }
}
