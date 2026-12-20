# Example 6 — Recurring Operational Reporting (`RF-LOCAL-PARITY-01`)

Demonstrates persistent cron scheduling (`5` active local schedules, unlimited disabled schedules), persistent two-lane worker queues, multi-region `PerShard` fan-out and `FanInAll` fan-in, regional failure reporting, DST & restart recovery, and schedule capacity diagnostics (`LOCAL_SCHEDULE_CAPACITY_EXHAUSTED`).

## Agent Prompt

> "Build a recurring operational reporting automation in Rippflow that runs on a cron schedule, fans out across regional shards to collect availability metrics, fans in to publish an executive digest, survives restarts and DST transitions, and inspects local schedule capacity."

## CLI Instructions

```sh
rippflow validate examples/local-parity-reference/06-recurring-operational-reporting/workflow.yaml \
  --handlers examples/local-parity-reference/06-recurring-operational-reporting/handlers.json

# Register a local cron schedule and inspect schedule capacity (5 active max, unlimited disabled)
rippflow automation schedules add --schedule-id daily-ops-digest \
  --workflow-name recurring-operational-reporting-reference \
  --cron "0 8 * * *" --tz "America/New_York" --json
rippflow capacity --json

rippflow run examples/local-parity-reference/06-recurring-operational-reporting/workflow.yaml \
  --handlers examples/local-parity-reference/06-recurring-operational-reporting/handlers.json \
  --input examples/local-parity-reference/06-recurring-operational-reporting/input.json \
  --shards us-east,eu-west,ap-south --durable --json

rippflow simulate --workflow examples/local-parity-reference/06-recurring-operational-reporting/workflow.yaml \
  --scenario examples/local-parity-reference/06-recurring-operational-reporting/scenarios/positive.scenario.json --json
rippflow simulate --workflow examples/local-parity-reference/06-recurring-operational-reporting/workflow.yaml \
  --scenario examples/local-parity-reference/06-recurring-operational-reporting/scenarios/negative.scenario.json --json
rippflow simulate --workflow examples/local-parity-reference/06-recurring-operational-reporting/workflow.yaml \
  --scenario examples/local-parity-reference/06-recurring-operational-reporting/scenarios/recovery.scenario.json --json
```
