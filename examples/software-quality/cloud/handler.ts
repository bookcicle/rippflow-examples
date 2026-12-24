// The guest receives evidence only. A trusted host performs one action per decision.
function decide(s: any): string {
  const runs = s.runs;
  if (s.status === 'start') return 'inspect_repo';
  if (!Array.isArray(runs) || runs[0] !== 0) return 'stop';
  if (s.status === 'baseline passed') return 'reproduce';
  if (['filed', 'unconfirmed', 'duplicate', 'escalated'].includes(s.status)) return 'report';
  if (runs.slice(1, 4).join() !== '1,1,1') return 'stop';
  if (s.status === 'proven') return s.discover ? 'file' : 'repair';
  if (s.status === 'reported') return 'repair';
  if (!Number.isInteger(s.attempt) || s.attempt < 0 || s.attempt > 3) return 'stop';
  if (s.status === 'rework') return s.attempt < 3 ? 'rework' + (s.attempt + 1) : 'stop';
  if (runs.slice(-6).join() !== '0,0,0,1,0,0') return 'stop';
  if (!(s.diff?.production > 0 && s.diff.production <= 3 && s.diff.tests === 1 &&
        s.diff.lines > 0 && s.diff.lines <= 200 && s.diff.productionLines <= 100)) return 'stop';
  if (s.status === 'tested') return 'review';
  if (s.status === 'approved') return 'accept';
  if (['verified', 'ready'].includes(s.status)) return 'report';
  return 'stop';
}

export const guest = {
  handle(ctx: any) {
    const state = JSON.parse(ctx.payloadJson || '{}');
    return {outcome: 'completed', payloadJson: JSON.stringify({action: decide(state)})};
  },
};
