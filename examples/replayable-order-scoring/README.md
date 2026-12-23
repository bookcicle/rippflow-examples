# Replayable Order Scoring (`dpv = 3`, `1.11.0+` Capability-Gated)

<!-- catalog:start -->
[All guides](../../examples/README.md#all-guides) · [By capability](../../README.md#explore-by-capability) · **Advanced** · 30+ min · Local walkthrough

**Goal** — Validate replay settings for a diamond workflow.

**Flow** — Score branches → deterministic join

**Requirements** — 1.11.0+ · replayable-execution-v1

**Validate the configuration** from the repository root

```sh
rippflow --installation-version 1.11.0 validate examples/replayable-order-scoring/workflow.yaml --handlers examples/replayable-order-scoring/handlers.json --json
```

**Try changing it** — Change an input and compare join results.

**Next** — [Recover from a worker failure](../../examples/failure/README.md)
<!-- catalog:end -->

> **Version & Capability Gate:** `durability.mode: replayable` requires a Rippflow `>= 1.11.0` installation that explicitly advertises `"replayable-execution-v1"` via `GET /v1/installation` (`RIPPFLOW_ENABLE_REPLAYABLE_MODE` is **disabled by default** pending live AWS certification). Targeting a `1.0.0–1.10.x` installation or an installation without `"replayable-execution-v1"` fails closed (`UNSUPPORTED_DURABILITY_MODE` / `VERSION_INCOMPATIBLE_REPLAYABLE_EXECUTION` / `REPLAYABLE_CAPABILITY_REQUIRED`) with zero silent downgrade.

This example demonstrates a 4-phase diamond workflow configured for replayable execution (`dpv = 3`):

1. `normalize_order` (`deterministic_replay_safe`, credential-free, pinned `handlerSha256`)
2. `score_risk` (`deterministic_replay_safe`, credential-free, pinned `handlerSha256`)
3. `fetch_fx_rate` (`nondeterministic_recorded`, recorded receipt keyed by authoritative `RF-ID-V2` operation ID)
4. `charge_customer` (`side_effect_idempotent`, joins `score_risk` + `fetch_fx_rate` under explicit `joinPayloadContract: deterministic_canonical_v1`, derives payment idempotency key from `replayContext.logicalOperationId`)

## Commands

Validate the `dpv = 3` replayable contract offline (targeting `1.11.0`):

```sh
rippflow --installation-version 1.11.0 validate examples/replayable-order-scoring/workflow.yaml --handlers examples/replayable-order-scoring/handlers.json --json
rippflow --installation-version 1.11.0 controls validate examples/replayable-order-scoring/workflow.yaml --json
```

Run the handler determinism and contract unit tests:

```sh
python3 -m unittest discover -s examples/replayable-order-scoring -p 'test_*.py' -v
```

Inspect authoritative anchor vs. non-authoritative ephemeral progress and cancel a running execution (`>= 1.11.0`, requires `controls:cancel`):

```sh
rippflow executions inspect <execution-id> --source authoritative --json
rippflow executions cancel <execution-id> --reason operator_stop --expected-ownership-epoch 1 --json
```
