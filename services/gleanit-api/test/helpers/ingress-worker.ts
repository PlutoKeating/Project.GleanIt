import { cloudflareDb } from '../../src/cloudflare';
import { ingressContract, type Scenario } from './ingress-contract';
export class IngressProbe {
  constructor(private readonly state: DurableObjectState, private readonly env: { DB: D1Database }) {}
  fetch(request: Request) {
    const scenario = new URL(request.url).pathname.slice(1) as Scenario;
    return ingressContract({ exclusive: async fn => {
      const outcome = await this.state.blockConcurrencyWhile(async () => {
        try { return { ok: true as const, value: await fn({ db: cloudflareDb(this.env.DB), storage: this.state.storage }) }; }
        catch (error) { return { ok: false as const, error }; }
      });
      if (!outcome.ok) throw outcome.error;
      return outcome.value;
    } }, scenario).then(Response.json);
  }
  alarm() {}
}
export default { fetch(request: Request, env: { PROBE: DurableObjectNamespace }) {
  return env.PROBE.get(env.PROBE.idFromName(new URL(request.url).pathname)).fetch(request);
} };
