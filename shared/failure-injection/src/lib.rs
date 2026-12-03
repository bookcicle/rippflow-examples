//! Deterministic fault injection across all 11 Rippflow workflow execution boundaries:
//! - before_dispatch
//! - during_guest
//! - after_guest_before_commit
//! - after_commit_before_ack
//! - during_fan_out
//! - during_fan_in
//! - during_callback
//! - during_budget_reconcile
//! - during_output_commit
//! - during_cancellation
//! - during_runtime_restart

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FaultBoundary {
    BeforeDispatch,
    DuringGuest,
    AfterGuestBeforeCommit,
    AfterCommitBeforeAck,
    DuringFanOut,
    DuringFanIn,
    DuringCallback,
    DuringBudgetReconcile,
    DuringOutputCommit,
    DuringCancellation,
    DuringRuntimeRestart,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FaultAction {
    Http429RateLimit { retry_after_ms: u64 },
    Http503Outage,
    TimeoutUnknownOutcome,
    WriteFailure,
    DropAckAfterCommit,
    CorruptPayload,
    AbortProcessSimulatedCrash,
    RejectUnauthorized,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FaultRule {
    pub rule_id: String,
    pub boundary: FaultBoundary,
    /// Optional target match (e.g. phase, provider, shard, path prefix; "*" matches all).
    pub target_pattern: String,
    /// 1-based hit indices on which to fire (e.g. `[1]` = fail once then succeed).
    pub trigger_hits: Vec<u32>,
    pub action: FaultAction,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FaultEvent {
    pub rule_id: String,
    pub boundary: FaultBoundary,
    pub target: String,
    pub hit_number: u32,
    pub action: FaultAction,
}

struct InjectorInner {
    rules: Vec<FaultRule>,
    hit_counts: BTreeMap<(FaultBoundary, String), u32>,
    fired_events: Vec<FaultEvent>,
}

#[derive(Clone, Default)]
pub struct FaultInjector {
    inner: Arc<Mutex<InjectorInner>>,
}

impl Default for InjectorInner {
    fn default() -> Self {
        Self {
            rules: Vec::new(),
            hit_counts: BTreeMap::new(),
            fired_events: Vec::new(),
        }
    }
}

impl FaultInjector {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_rule(&self, rule: FaultRule) {
        let mut g = self.inner.lock().expect("fault injector lock");
        g.rules.push(rule);
    }

    pub fn clear(&self) {
        let mut g = self.inner.lock().expect("fault injector lock");
        g.rules.clear();
        g.hit_counts.clear();
        g.fired_events.clear();
    }

    /// Evaluates whether a fault should trigger for `(boundary, target)`.
    pub fn check(&self, boundary: FaultBoundary, target: &str) -> Option<FaultAction> {
        let mut g = self.inner.lock().expect("fault injector lock");
        let key = (boundary.clone(), target.to_string());
        let hit = {
            let entry = g.hit_counts.entry(key).or_insert(0);
            *entry += 1;
            *entry
        };
        let matched = g
            .rules
            .iter()
            .find(|r| {
                r.boundary == boundary
                    && (r.target_pattern == "*"
                        || target == r.target_pattern
                        || target.contains(&r.target_pattern))
                    && (r.trigger_hits.is_empty() || r.trigger_hits.contains(&hit))
            })
            .cloned();
        if let Some(rule) = matched {
            g.fired_events.push(FaultEvent {
                rule_id: rule.rule_id,
                boundary,
                target: target.to_string(),
                hit_number: hit,
                action: rule.action.clone(),
            });
            return Some(rule.action);
        }
        None
    }

    pub fn fired_events(&self) -> Vec<FaultEvent> {
        self.inner
            .lock()
            .expect("fault injector lock")
            .fired_events
            .clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fires_only_on_configured_hits_then_recovers() {
        let inj = FaultInjector::new();
        inj.add_rule(FaultRule {
            rule_id: "r1".into(),
            boundary: FaultBoundary::DuringOutputCommit,
            target_pattern: "shard-001".into(),
            trigger_hits: vec![1],
            action: FaultAction::WriteFailure,
        });
        assert_eq!(
            inj.check(FaultBoundary::DuringOutputCommit, "shard-001"),
            Some(FaultAction::WriteFailure)
        );
        assert_eq!(
            inj.check(FaultBoundary::DuringOutputCommit, "shard-001"),
            None
        );
        assert_eq!(inj.fired_events().len(), 1);
    }
}
