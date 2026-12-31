//! Background command/daemon manager and `manage_task` tool (Wave 1 Track 2).
//!
//! Wave 0 ships this minimal compile-ready stub so `tools::mod` and `ToolContext`
//! stay frozen while Track 2 implements the full Job-Object `TaskManager`.

pub struct TaskManager;

impl TaskManager {
    pub fn new() -> Self {
        Self
    }

    pub fn shutdown_all(&self) {}
}

impl Default for TaskManager {
    fn default() -> Self {
        Self::new()
    }
}
