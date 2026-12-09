//! Durable run state machine.
//!
//! Every transition is validated here and persisted by the journal before the
//! work it describes begins, so after a crash the journal never claims less
//! progress than was attempted.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

macro_rules! run_states {
    ($($variant:ident => $name:literal),+ $(,)?) => {
        /// State of a verification run.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "SCREAMING_SNAKE_CASE")]
        pub enum RunState {
            $(
                #[doc = $name]
                $variant
            ),+
        }

        impl RunState {
            /// Every state.
            pub const ALL: &'static [RunState] = &[$(RunState::$variant),+];

            /// Stable name used in the journal and in JSON.
            pub const fn as_str(self) -> &'static str {
                match self { $(RunState::$variant => $name),+ }
            }
        }
    };
}

run_states! {
    Created => "CREATED",
    Preflight => "PREFLIGHT",
    Capturing => "CAPTURING",
    SnapshotReady => "SNAPSHOT_READY",
    BaselineStarting => "BASELINE_STARTING",
    BaselineVerifying => "BASELINE_VERIFYING",
    CandidateStarting => "CANDIDATE_STARTING",
    UpgradeRunning => "UPGRADE_RUNNING",
    CandidateVerifying => "CANDIDATE_VERIFYING",
    RollbackStarting => "ROLLBACK_STARTING",
    RollbackVerifying => "ROLLBACK_VERIFYING",
    Comparing => "COMPARING",
    Reporting => "REPORTING",
    Cleaning => "CLEANING",
    Completed => "COMPLETED",
    Failed => "FAILED",
    Blocked => "BLOCKED",
    Cancelled => "CANCELLED",
    Interrupted => "INTERRUPTED",
}

/// A transition the state machine does not allow.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("illegal run state transition {from} -> {to}")]
pub struct IllegalTransition {
    /// Current state.
    pub from: RunState,
    /// Requested state.
    pub to: RunState,
}

impl RunState {
    /// True when the run is over and no process will advance it.
    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Failed | Self::Blocked | Self::Cancelled
        )
    }

    /// True when a resume may restart the rehearsal from a finished snapshot.
    pub const fn is_resumable(self) -> bool {
        matches!(self, Self::Interrupted)
    }

    const fn forward(self) -> Option<Self> {
        Some(match self {
            Self::Created => Self::Preflight,
            Self::Preflight => Self::Capturing,
            Self::Capturing => Self::SnapshotReady,
            Self::SnapshotReady => Self::BaselineStarting,
            Self::BaselineStarting => Self::BaselineVerifying,
            Self::BaselineVerifying => Self::CandidateStarting,
            Self::CandidateStarting => Self::UpgradeRunning,
            Self::UpgradeRunning => Self::CandidateVerifying,
            Self::CandidateVerifying | Self::RollbackVerifying => Self::Comparing,
            // Optional: only runs that rehearse a rollback pass through these.
            Self::RollbackStarting => Self::RollbackVerifying,
            Self::Comparing => Self::Reporting,
            Self::Reporting => Self::Cleaning,
            Self::Cleaning => Self::Completed,
            Self::Completed
            | Self::Failed
            | Self::Blocked
            | Self::Cancelled
            | Self::Interrupted => return None,
        })
    }

    /// Validates a transition.
    pub fn transition(self, to: Self) -> Result<Self, IllegalTransition> {
        let legal = match to {
            // Any live run can stop early.
            Self::Failed | Self::Blocked | Self::Cancelled => !self.is_terminal(),
            // Only a live run can be found interrupted.
            Self::Interrupted => !self.is_terminal() && self != Self::Interrupted,
            // Cleanup may start from anywhere that is not terminal. A candidate
            // that fails to come up is evidence, so verification and comparison
            // can follow directly.
            Self::Cleaning => !self.is_terminal(),
            // Resume re-enters at the snapshot.
            Self::SnapshotReady => matches!(self, Self::Capturing | Self::Interrupted),
            // The rollback rehearsal follows the candidate's verification.
            Self::RollbackStarting => self == Self::CandidateVerifying,
            // A baseline that cannot start still produces a report, and so does a
            // rollback that could not even begin.
            Self::Comparing => matches!(
                self,
                Self::CandidateVerifying
                    | Self::RollbackStarting
                    | Self::RollbackVerifying
                    | Self::BaselineStarting
                    | Self::BaselineVerifying
            ),
            _ => self.forward() == Some(to),
        };
        if legal {
            Ok(to)
        } else {
            Err(IllegalTransition { from: self, to })
        }
    }
}

impl fmt::Display for RunState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A journal value that is not a known state.
#[derive(Debug, Clone, thiserror::Error)]
#[error("unknown run state {0:?}")]
pub struct UnknownState(pub String);

impl FromStr for RunState {
    type Err = UnknownState;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .iter()
            .copied()
            .find(|s| s.as_str() == value)
            .ok_or_else(|| UnknownState(value.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn happy_path_is_legal() {
        let mut state = RunState::Created;
        while let Some(next) = state.forward() {
            state = state.transition(next).unwrap();
        }
        assert_eq!(state, RunState::Completed);
    }

    #[test]
    fn the_rollback_rehearsal_is_an_optional_detour_after_the_candidate() {
        let mut state = RunState::CandidateVerifying;
        for next in [
            RunState::RollbackStarting,
            RunState::RollbackVerifying,
            RunState::Comparing,
            RunState::Reporting,
        ] {
            state = state.transition(next).unwrap();
        }
        assert_eq!(state, RunState::Reporting);
        // It cannot be entered from anywhere else. One that could not even start
        // (the upgraded data could not be exported) still reaches the comparison.
        assert!(
            RunState::BaselineVerifying
                .transition(RunState::RollbackStarting)
                .is_err()
        );
        assert!(
            RunState::RollbackStarting
                .transition(RunState::Comparing)
                .is_ok()
        );
        assert!(
            RunState::RollbackVerifying
                .transition(RunState::CandidateVerifying)
                .is_err()
        );
    }

    #[test]
    fn phases_cannot_be_skipped() {
        assert!(
            RunState::Preflight
                .transition(RunState::BaselineStarting)
                .is_err()
        );
        assert!(RunState::Created.transition(RunState::Completed).is_err());
    }

    #[test]
    fn terminal_states_are_final() {
        for from in RunState::ALL.iter().filter(|s| s.is_terminal()) {
            for to in RunState::ALL {
                assert!(from.transition(*to).is_err(), "{from} -> {to}");
            }
        }
    }

    #[test]
    fn names_round_trip() {
        for state in RunState::ALL {
            assert_eq!(&state.as_str().parse::<RunState>().unwrap(), state);
        }
    }
}
