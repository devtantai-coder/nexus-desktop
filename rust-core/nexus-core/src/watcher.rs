//! Workspace file watcher (port of `watcher.ts`).
//!
//! std has no recursive watcher, so `watch` is a no-op that keeps the public
//! surface and batching helpers. Hosts that need real watching should keep using
//! the TypeScript core for `workspace.watch`.

use crate::events::EventBus;
use crate::util::{is_ignored_name, to_posix};

fn ignored_component(relative_path: &str) -> bool {
    relative_path.split('/').any(is_ignored_name)
}

pub struct WorkspaceWatcher {
    events: EventBus,
    on_workspace_changed: Option<Box<dyn Fn(&str) + Send + Sync>>,
}

impl WorkspaceWatcher {
    pub fn new(
        events: EventBus,
        on_workspace_changed: Option<Box<dyn Fn(&str) + Send + Sync>>,
    ) -> Self {
        Self {
            events,
            on_workspace_changed,
        }
    }

    /// No-op: recursive FS watching is not available without an inotify crate.
    pub fn watch(&self, _project_id: &str, _root: &str) {}

    pub fn unwatch(&self, _project_id: &str) {}

    pub fn unwatch_all(&self) {}

    /// Emit a synthetic change batch (used by tests / manual invalidation).
    pub fn notify(&self, project_id: &str, changes: &[(String, String)]) {
        if changes.is_empty() {
            return;
        }
        if let Some(cb) = &self.on_workspace_changed {
            cb(project_id);
        }
        for (path, kind) in changes {
            let relative = to_posix(path);
            if relative.is_empty() || ignored_component(&relative) {
                continue;
            }
            self.events.emit(
                "workspace.file.changed",
                serde_json::json!({ "projectId": project_id, "path": relative, "kind": kind }),
            );
        }
        self.events.emit(
            "git.status.changed",
            serde_json::json!({ "projectId": project_id }),
        );
    }
}