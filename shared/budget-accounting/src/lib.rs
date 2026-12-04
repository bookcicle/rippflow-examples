//! Application-level atomic concurrent budget reservation, reconciliation, release,
//! retry, cancellation, and conservative unknown-timeout-outcome accounting.
//!
//! **Explicit Scope Boundary (RF-EXAMPLES-01 Section 9):**
//! This ledger is an **application-level local host broker** used alongside Rippflow's
//! declarative `controls:` policy schema (`rippflow controls validate`). It does NOT
//! masquerade as a native Rippflow Cloud runtime budget engine. Where upstream provider
//! billing is unknown after a post-submission timeout, the reservation is retained
//! conservatively (`UnknownOutcomeRetained`) rather than assuming zero cost.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

pub const ENFORCEMENT_SCOPE: &str = "application_level_host_broker";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReservationState {
    Reserved,
    Committed,
    Released,
    Cancelled,
    UnknownOutcomeRetained,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReservationRecord {
    pub operation_id: String,
    pub provider: String,
    pub model: String,
    pub attempt: u32,
    pub reserved_micro_usd: u64,
    pub reserved_tokens: u64,
    pub committed_micro_usd: u64,
    pub committed_tokens: u64,
    pub state: ReservationState,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BudgetSnapshot {
    pub enforcement_scope: String,
    pub budget_id: String,
    pub max_authorized_micro_usd: u64,
    pub committed_micro_usd: u64,
    pub outstanding_reserved_micro_usd: u64,
    pub unknown_outcome_retained_micro_usd: u64,
    pub remaining_micro_usd: u64,
    pub max_authorized_tokens: u64,
    pub committed_tokens: u64,
    pub outstanding_reserved_tokens: u64,
    pub active_reservations: usize,
    pub total_operations: usize,
    pub denied_admissions: u64,
    pub duplicate_reservations_deduped: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReserveRequest {
    pub operation_id: String,
    pub provider: String,
    pub model: String,
    #[serde(default = "default_attempt")]
    pub attempt: u32,
    pub estimated_micro_usd: u64,
    pub estimated_tokens: u64,
}

fn default_attempt() -> u32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReserveDecision {
    pub admitted: bool,
    pub idempotent_replay: bool,
    pub reason: String,
    pub enforcement_scope: String,
    pub snapshot: BudgetSnapshot,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReconcileRequest {
    pub operation_id: String,
    pub actual_micro_usd: u64,
    pub actual_tokens: u64,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseRequest {
    pub operation_id: String,
    pub cancelled: bool,
    pub unknown_provider_outcome: bool,
    pub reason: String,
}

struct LedgerInner {
    budget_id: String,
    max_authorized_micro_usd: u64,
    max_authorized_tokens: u64,
    committed_micro_usd: u64,
    outstanding_reserved_micro_usd: u64,
    unknown_outcome_retained_micro_usd: u64,
    committed_tokens: u64,
    outstanding_reserved_tokens: u64,
    denied_admissions: u64,
    duplicate_reservations_deduped: u64,
    records: BTreeMap<String, ReservationRecord>,
}

impl LedgerInner {
    fn snapshot(&self) -> BudgetSnapshot {
        let encumbered = self
            .committed_micro_usd
            .saturating_add(self.outstanding_reserved_micro_usd)
            .saturating_add(self.unknown_outcome_retained_micro_usd);
        let active_reservations = self
            .records
            .values()
            .filter(|r| r.state == ReservationState::Reserved)
            .count();
        BudgetSnapshot {
            enforcement_scope: ENFORCEMENT_SCOPE.to_string(),
            budget_id: self.budget_id.clone(),
            max_authorized_micro_usd: self.max_authorized_micro_usd,
            committed_micro_usd: self.committed_micro_usd,
            outstanding_reserved_micro_usd: self.outstanding_reserved_micro_usd,
            unknown_outcome_retained_micro_usd: self.unknown_outcome_retained_micro_usd,
            remaining_micro_usd: self.max_authorized_micro_usd.saturating_sub(encumbered),
            max_authorized_tokens: self.max_authorized_tokens,
            committed_tokens: self.committed_tokens,
            outstanding_reserved_tokens: self.outstanding_reserved_tokens,
            active_reservations,
            total_operations: self.records.len(),
            denied_admissions: self.denied_admissions,
            duplicate_reservations_deduped: self.duplicate_reservations_deduped,
        }
    }
}

#[derive(Clone)]
pub struct AtomicBudgetLedger {
    inner: Arc<Mutex<LedgerInner>>,
}

impl AtomicBudgetLedger {
    pub fn new(
        budget_id: impl Into<String>,
        max_authorized_micro_usd: u64,
        max_authorized_tokens: u64,
    ) -> Self {
        Self {
            inner: Arc::new(Mutex::new(LedgerInner {
                budget_id: budget_id.into(),
                max_authorized_micro_usd,
                max_authorized_tokens,
                committed_micro_usd: 0,
                outstanding_reserved_micro_usd: 0,
                unknown_outcome_retained_micro_usd: 0,
                committed_tokens: 0,
                outstanding_reserved_tokens: 0,
                denied_admissions: 0,
                duplicate_reservations_deduped: 0,
                records: BTreeMap::new(),
            })),
        }
    }

    /// Atomically reserves estimated cost + tokens under mutex serialization.
    /// Idempotent per `operation_id` so duplicate work deliveries never double-reserve.
    pub fn reserve(&self, req: ReserveRequest) -> ReserveDecision {
        let mut g = self.inner.lock().expect("budget ledger lock poisoned");
        if let Some(existing) = g.records.get(&req.operation_id).cloned() {
            g.duplicate_reservations_deduped += 1;
            let admitted = matches!(
                existing.state,
                ReservationState::Reserved | ReservationState::Committed
            );
            return ReserveDecision {
                admitted,
                idempotent_replay: true,
                reason: format!("idempotent replay for operation '{}' ({:?})", req.operation_id, existing.state),
                enforcement_scope: ENFORCEMENT_SCOPE.to_string(),
                snapshot: g.snapshot(),
            };
        }

        let projected_cost = g
            .committed_micro_usd
            .saturating_add(g.outstanding_reserved_micro_usd)
            .saturating_add(g.unknown_outcome_retained_micro_usd)
            .saturating_add(req.estimated_micro_usd);
        let projected_tokens = g
            .committed_tokens
            .saturating_add(g.outstanding_reserved_tokens)
            .saturating_add(req.estimated_tokens);

        if projected_cost > g.max_authorized_micro_usd {
            g.denied_admissions += 1;
            return ReserveDecision {
                admitted: false,
                idempotent_replay: false,
                reason: format!(
                    "BUDGET_EXHAUSTED_USD: projected {} micro-USD exceeds authorized ceiling {} micro-USD",
                    projected_cost, g.max_authorized_micro_usd
                ),
                enforcement_scope: ENFORCEMENT_SCOPE.to_string(),
                snapshot: g.snapshot(),
            };
        }

        if projected_tokens > g.max_authorized_tokens {
            g.denied_admissions += 1;
            return ReserveDecision {
                admitted: false,
                idempotent_replay: false,
                reason: format!(
                    "BUDGET_EXHAUSTED_TOKENS: projected {} tokens exceeds authorized ceiling {}",
                    projected_tokens, g.max_authorized_tokens
                ),
                enforcement_scope: ENFORCEMENT_SCOPE.to_string(),
                snapshot: g.snapshot(),
            };
        }

        g.outstanding_reserved_micro_usd = g
            .outstanding_reserved_micro_usd
            .saturating_add(req.estimated_micro_usd);
        g.outstanding_reserved_tokens = g
            .outstanding_reserved_tokens
            .saturating_add(req.estimated_tokens);
        g.records.insert(
            req.operation_id.clone(),
            ReservationRecord {
                operation_id: req.operation_id,
                provider: req.provider,
                model: req.model,
                attempt: req.attempt,
                reserved_micro_usd: req.estimated_micro_usd,
                reserved_tokens: req.estimated_tokens,
                committed_micro_usd: 0,
                committed_tokens: 0,
                state: ReservationState::Reserved,
                note: None,
            },
        );
        ReserveDecision {
            admitted: true,
            idempotent_replay: false,
            reason: "admitted".to_string(),
            enforcement_scope: ENFORCEMENT_SCOPE.to_string(),
            snapshot: g.snapshot(),
        }
    }

    /// Reconciles a completed operation: releases its reservation and commits actual usage.
    /// Idempotent if already committed.
    pub fn reconcile(&self, req: ReconcileRequest) -> anyhow::Result<BudgetSnapshot> {
        let mut g = self.inner.lock().expect("budget ledger lock poisoned");
        let Some(existing) = g.records.get(&req.operation_id).cloned() else {
            anyhow::bail!("unknown budget reservation '{}'", req.operation_id);
        };
        if existing.state == ReservationState::Committed {
            return Ok(g.snapshot());
        }
        if existing.state != ReservationState::Reserved {
            anyhow::bail!(
                "cannot reconcile reservation '{}' in terminal state {:?}",
                req.operation_id,
                existing.state
            );
        }

        g.outstanding_reserved_micro_usd = g
            .outstanding_reserved_micro_usd
            .saturating_sub(existing.reserved_micro_usd);
        g.outstanding_reserved_tokens = g
            .outstanding_reserved_tokens
            .saturating_sub(existing.reserved_tokens);
        g.committed_micro_usd = g.committed_micro_usd.saturating_add(req.actual_micro_usd);
        g.committed_tokens = g.committed_tokens.saturating_add(req.actual_tokens);

        if let Some(rec) = g.records.get_mut(&req.operation_id) {
            rec.committed_micro_usd = req.actual_micro_usd;
            rec.committed_tokens = req.actual_tokens;
            rec.state = ReservationState::Committed;
            rec.note = req.note;
        }
        Ok(g.snapshot())
    }

    /// Releases or conservatively retains a reservation on error, cancellation, or timeout.
    /// If `unknown_provider_outcome == true`, the reserved spend is NOT returned to available
    /// headroom (conservative admission control for timed-out post-submission LLM calls).
    pub fn release(&self, req: ReleaseRequest) -> anyhow::Result<BudgetSnapshot> {
        let mut g = self.inner.lock().expect("budget ledger lock poisoned");
        let Some(existing) = g.records.get(&req.operation_id).cloned() else {
            anyhow::bail!("unknown budget reservation '{}'", req.operation_id);
        };
        if existing.state != ReservationState::Reserved {
            return Ok(g.snapshot());
        }

        g.outstanding_reserved_micro_usd = g
            .outstanding_reserved_micro_usd
            .saturating_sub(existing.reserved_micro_usd);
        g.outstanding_reserved_tokens = g
            .outstanding_reserved_tokens
            .saturating_sub(existing.reserved_tokens);

        let new_state = if req.unknown_provider_outcome {
            g.unknown_outcome_retained_micro_usd = g
                .unknown_outcome_retained_micro_usd
                .saturating_add(existing.reserved_micro_usd);
            ReservationState::UnknownOutcomeRetained
        } else if req.cancelled {
            ReservationState::Cancelled
        } else {
            ReservationState::Released
        };

        if let Some(rec) = g.records.get_mut(&req.operation_id) {
            rec.state = new_state;
            rec.note = Some(req.reason);
        }
        Ok(g.snapshot())
    }

    pub fn snapshot(&self) -> BudgetSnapshot {
        self.inner.lock().expect("budget ledger lock poisoned").snapshot()
    }

    pub fn records(&self) -> Vec<ReservationRecord> {
        self.inner
            .lock()
            .expect("budget ledger lock poisoned")
            .records
            .values()
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn concurrent_reservations_never_overshoot_ceiling() {
        // Ceiling: 1000 micro-USD; 32 threads each attempt to reserve 100 micro-USD -> strictly 10 admitted.
        let ledger = AtomicBudgetLedger::new("concurrent-test", 1_000, 100_000);
        let handles: Vec<_> = (0..32)
            .map(|i| {
                let l = ledger.clone();
                thread::spawn(move || {
                    l.reserve(ReserveRequest {
                        operation_id: format!("op-{i}"),
                        provider: "mock-alpha".into(),
                        model: "meridian-mock-small".into(),
                        attempt: 1,
                        estimated_micro_usd: 100,
                        estimated_tokens: 1_000,
                    })
                    .admitted
                })
            })
            .collect();
        let admitted_count = handles
            .into_iter()
            .map(|h| h.join().unwrap())
            .filter(|&ok| ok)
            .count();
        assert_eq!(admitted_count, 10);
        let snap = ledger.snapshot();
        assert_eq!(snap.outstanding_reserved_micro_usd, 1_000);
        assert_eq!(snap.remaining_micro_usd, 0);
        assert_eq!(snap.denied_admissions, 22);
    }

    #[test]
    fn unknown_timeout_retains_conservative_spend() {
        let ledger = AtomicBudgetLedger::new("timeout-test", 500, 50_000);
        let r = ledger.reserve(ReserveRequest {
            operation_id: "op-timeout".into(),
            provider: "mock-alpha".into(),
            model: "meridian-mock-pro".into(),
            attempt: 1,
            estimated_micro_usd: 400,
            estimated_tokens: 4_000,
        });
        assert!(r.admitted);
        let snap = ledger
            .release(ReleaseRequest {
                operation_id: "op-timeout".into(),
                cancelled: false,
                unknown_provider_outcome: true,
                reason: "provider HTTP timeout after request submission".into(),
            })
            .unwrap();
        assert_eq!(snap.outstanding_reserved_micro_usd, 0);
        assert_eq!(snap.unknown_outcome_retained_micro_usd, 400);
        assert_eq!(snap.remaining_micro_usd, 100);
        // Subsequent 200 micro-USD request must be denied because conservative retention holds 400
        let r2 = ledger.reserve(ReserveRequest {
            operation_id: "op-second".into(),
            provider: "mock-alpha".into(),
            model: "meridian-mock-pro".into(),
            attempt: 1,
            estimated_micro_usd: 200,
            estimated_tokens: 2_000,
        });
        assert!(!r2.admitted);
    }
}
