// 正式的 Worker 与 Durable Object，外加一条只给测试的路：把一个账号写成「早就登记过」。
import worker from '../../src/index';
import { DeviceRegistry as Real, type CloudflareEnv } from '../../src/cloudflare';

export class DeviceRegistry extends Real {
  constructor(private readonly state: DurableObjectState, env: CloudflareEnv) { super(state, env); }
  override async fetch(request: Request) {
    if (new URL(request.url).hostname !== 'fixture') return super.fetch(request);
    await this.state.storage.put('default', { state: 'registered', registered_at: 0 });
    return new Response(null, { status: 204 });
  }
}
export default {
  async fetch(request: Request, env: CloudflareEnv, ctx: ExecutionContext) {
    const owner = new URL(request.url).searchParams.get('enrolled');
    if (!owner) return worker.fetch(request, env, ctx);
    const namespace = env.DEVICE_REGISTRY!;
    return namespace.get(namespace.idFromName(owner)).fetch('https://fixture/');
  },
};
