//! Host vs. WinPE deployment environment detection and workflow recommendation
//! (Phase 5 — Topic 33).

use serde::{Deserialize, Serialize};

/// Execution runtime hosting Xivig PortableOS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HostEnvironment {
    StandardWindows,
    WinPe,
    Simulation,
}

/// Recommended staging workflow depending on target lock/boot constraints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowRecommendation {
    pub current_env: HostEnvironment,
    pub requires_winpe_staging: bool,
    pub reason: String,
}

/// Detects whether the current process is running inside Windows PE (`X:\windows\system32` + `MiniNT`).
pub fn detect_environment(is_minint_present: bool, simulated: bool) -> HostEnvironment {
    if simulated {
        HostEnvironment::Simulation
    } else if is_minint_present {
        HostEnvironment::WinPe
    } else {
        HostEnvironment::StandardWindows
    }
}

/// Decides whether WinPE staging is required before writing partitions/boot files.
pub fn recommend_workflow(
    current_env: HostEnvironment,
    target_has_locked_volumes: bool,
    is_external_usb_target: bool,
) -> WorkflowRecommendation {
    if current_env == HostEnvironment::WinPe {
        return WorkflowRecommendation {
            current_env,
            requires_winpe_staging: false,
            reason: "Already running inside isolated WinPE environment.".to_string(),
        };
    }

    if target_has_locked_volumes {
        return WorkflowRecommendation {
            current_env,
            requires_winpe_staging: true,
            reason:
                "Target disk contains active/locked volumes; reboot into WinPE staging to modify safely."
                    .to_string(),
        };
    }

    if is_external_usb_target {
        return WorkflowRecommendation {
            current_env,
            requires_winpe_staging: false,
            reason: "External USB disk can be provisioned offline from standard Windows with dedicated ESP (/p)."
                .to_string(),
        };
    }

    WorkflowRecommendation {
        current_env,
        requires_winpe_staging: false,
        reason:
            "Unmounted secondary internal disk can be provisioned safely from standard Windows."
                .to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recommends_winpe_when_target_has_locked_volumes() {
        let rec = recommend_workflow(HostEnvironment::StandardWindows, true, false);
        assert!(rec.requires_winpe_staging);
    }

    #[test]
    fn allows_offline_external_usb_from_standard_windows() {
        let rec = recommend_workflow(HostEnvironment::StandardWindows, false, true);
        assert!(!rec.requires_winpe_staging);
    }
}
