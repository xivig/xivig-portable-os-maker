//! Controlled step executor, dry-run command runner, and job status tracking
//! (Phase 4 & Phase 7 — Safety Rules 4, 8, and 9).

use portableos_errors::PortableOsError;
use serde::{Deserialize, Serialize};

/// Lifecycle state matching the official deployment workflow flowchart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DeploymentJobStatus {
    Planned,
    CancelledSafely,
    Revalidating,
    Executing,
    Verifying,
    Completed,
    RecoveryRequired,
}

/// Typed, allowlisted command description recorded during dry-run or execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedCommand {
    pub program: String,
    pub args: Vec<String>,
    pub stage: String,
    pub destructive: bool,
}

/// Summary of a dry-run (simulation) execution across an immutable `DeploymentPlan`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DryRunExecutionReport {
    pub plan_id: String,
    pub status: DeploymentJobStatus,
    pub identity_revalidated: bool,
    pub commands: Vec<PlannedCommand>,
    pub diskpart_script: String,
    pub verification_passed: bool,
    pub notes: Vec<String>,
}

/// Execution boundary separating planning/orchestration from real OS process invocation.
pub trait CommandRunner {
    fn execute(&mut self, cmd: &PlannedCommand) -> Result<String, PortableOsError>;
}

/// Safe dry-run runner that records every allowlisted command without modifying any disk.
#[derive(Debug, Default, Clone)]
pub struct DryRunCommandRunner {
    recorded: Vec<PlannedCommand>,
}

impl DryRunCommandRunner {
    pub fn into_commands(self) -> Vec<PlannedCommand> {
        self.recorded
    }
}

impl CommandRunner for DryRunCommandRunner {
    fn execute(&mut self, cmd: &PlannedCommand) -> Result<String, PortableOsError> {
        tracing::info!(
            program = %cmd.program,
            stage = %cmd.stage,
            destructive = cmd.destructive,
            "Dry-run recorded allowlisted command"
        );
        self.recorded.push(cmd.clone());
        Ok("DRY_RUN_OK".to_string())
    }
}

/// Resolves job cancellation state cleanly depending on whether disk writes already began
/// (Phase 7 — Topic 49, Safety Rule 9).
pub fn resolve_cancellation_status(writes_started: bool) -> DeploymentJobStatus {
    if writes_started {
        DeploymentJobStatus::RecoveryRequired
    } else {
        DeploymentJobStatus::CancelledSafely
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_status_reflects_write_boundary() {
        assert_eq!(
            resolve_cancellation_status(false),
            DeploymentJobStatus::CancelledSafely
        );
        assert_eq!(
            resolve_cancellation_status(true),
            DeploymentJobStatus::RecoveryRequired
        );
    }
}
