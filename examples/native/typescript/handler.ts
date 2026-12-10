import fs from "node:fs";

interface RunnerContext {
  phase?: string;
  input?: {
    requireRework?: boolean;
    forceError?: boolean;
    orderId?: string;
  };
}

interface PhaseOutcome {
  status: "completed" | "rework";
  reason?: string;
  output: {
    runtime: "typescript-native";
    phase: string;
    orderId: string;
    accepted: boolean;
  };
}

const raw: string = fs.readFileSync(0, "utf8").trim();
if (!raw) {
  console.error("invalid RunnerContext JSON on stdin");
  process.exit(2);
}

const ctx: RunnerContext = JSON.parse(raw) as RunnerContext;
const orderId: string = ctx.input?.orderId ?? "unknown";
const phase: string = ctx.phase ?? "score";

if (ctx.input?.forceError === true) {
  console.error("simulated native typescript handler failure");
  process.exit(1);
}

const outcome: PhaseOutcome =
  ctx.input?.requireRework === true
    ? {
        status: "rework",
        reason: "native_typescript_rework_requested",
        output: { runtime: "typescript-native", phase, orderId, accepted: false },
      }
    : {
        status: "completed",
        output: { runtime: "typescript-native", phase, orderId, accepted: true },
      };

process.stdout.write(`${JSON.stringify(outcome)}\n`);
