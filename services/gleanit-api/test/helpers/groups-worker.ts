import worker from '../../src/index';
import { DeviceRegistry as ProductionRegistry, type CloudflareEnv } from '../../src/cloudflare';

/** Test-only fault injection and inspection; the public entry is the production Worker. */
export class DeviceRegistry extends ProductionRegistry {
  private readonly fault: { key: string | null };
  constructor(private readonly state: DurableObjectState, env: CloudflareEnv) {
    const fault: { key: string | null } = { key: null };
    const storage = new Proxy(state.storage, { get(target, prop) {
      if (prop === 'put') return async (key: string | Record<string, unknown>, value?: unknown) => {
        if (!fault.key) return typeof key === 'string' ? target.put(key, value) : target.put(key);
        const prefix = fault.key; fault.key = null;
        await target.transaction(async tx => {
          for (const [name, data] of typeof key === 'string' ? [[key, value]] : Object.entries(key)) {
            await tx.put(String(name), data);
            if (String(name).startsWith(prefix)) throw new Error('synthetic group storage failure');
          }
        });
      };
      const value = Reflect.get(target, prop, target);
      return typeof value === 'function' ? value.bind(target) : value;
    } });
    const instrumented = new Proxy(state, { get(target, prop) {
      if (prop === 'storage') return storage;
      const value = Reflect.get(target, prop, target);
      return typeof value === 'function' ? value.bind(target) : value;
    } });
    super(instrumented, env); this.fault = fault;
  }
  override async fetch(req: Request) {
    const url = new URL(req.url);
    if (url.pathname === '/__groups-dump') return Response.json(Object.fromEntries(await this.state.storage.list()));
    if (url.pathname === '/__groups-fault') { this.fault.key = url.searchParams.get('key'); return new Response(null, { status: 204 }); }
    return super.fetch(req);
  }
}
export default worker;
