import { cloudflareDb } from '../../src/cloudflare';
import { onboardingCrashContract, consumedAlarmContract } from '../helpers/onboarding-contract';
import { rosterContract } from '../helpers/roster-contract';
export class OnboardingProbe {
  constructor(private readonly state: DurableObjectState, private readonly env: { DB: D1Database }) {}
  fetch(request: Request) {
    return this.state.blockConcurrencyWhile(async () => {
      if (new URL(request.url).pathname === '/roster') return Response.json(await rosterContract({ db: cloudflareDb(this.env.DB), storage: this.state.storage }));
      if (new URL(request.url).pathname === '/alarm') return Response.json(await consumedAlarmContract({ db: cloudflareDb(this.env.DB), storage: this.state.storage }));
      const { enrollment, deletion, suffix } = await request.json() as { enrollment: string; deletion: string | null; suffix: string };
      return Response.json(await onboardingCrashContract({ db: cloudflareDb(this.env.DB), storage: this.state.storage }, enrollment, deletion, suffix));
    });
  }
  alarm() {} // Fault matrix consumes retry explicitly before releasing the probe gate.
}
export default { fetch(request: Request, env: { PROBE: DurableObjectNamespace }) {
  return env.PROBE.get(env.PROBE.idFromName(new URL(request.url).pathname)).fetch(request);
} };
