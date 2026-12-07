import type { Env } from './config';
import type { MetaDb, MetaStatement } from './platform';
import { Registry } from './registry';

export type CloudflareEnv = Omit<Env, 'DB' | 'DEVICE_REGISTRY'> & {
  DB?: D1Database;
  DEVICE_REGISTRY?: DurableObjectNamespace;
};

class Statement implements MetaStatement {
  constructor(readonly native: D1PreparedStatement) {}
  bind(...values: unknown[]) { return new Statement(this.native.bind(...values)); }
  first<T = Record<string, unknown>>() { return this.native.first<T>(); }
  all<T = Record<string, unknown>>() { return this.native.all<T>(); }
  run() { return this.native.run(); }
}

export function cloudflareDb(db: D1Database): MetaDb {
  return {
    prepare: sql => new Statement(db.prepare(sql)),
    batch: statements => db.batch(statements.map(statement => {
      if (!(statement instanceof Statement)) throw new TypeError('foreign D1 statement');
      return statement.native;
    })),
  };
}

export function cloudflareEnv(env: CloudflareEnv): Env {
  const namespace = env.DEVICE_REGISTRY;
  return {
    ...env,
    DB: env.DB && cloudflareDb(env.DB),
    DEVICE_REGISTRY: namespace && { fetch: (owner, request) => namespace.get(namespace.idFromName(owner)).fetch(request) },
  };
}

/** Keep the deployed class name and registry-v1 namespace identity. */
export class DeviceRegistry {
  private readonly registry: Registry;
  constructor(state: DurableObjectState, env: CloudflareEnv) {
    const db = env.DB && cloudflareDb(env.DB);
    const group = async (request: Request) => {
      if (!env.DEVICE_REGISTRY) return new Response(null, { status: 503 });
      const [, kind, authority, room] = new URL(request.url).pathname.split('/');
      if (kind !== 'group') return new Response(null, { status: 403 });
      return env.DEVICE_REGISTRY.get(env.DEVICE_REGISTRY.idFromName(`group:${authority}:${room}`)).fetch(request);
    };
    this.registry = new Registry({
      exclusive: async fn => {
        // An exception escaping blockConcurrencyWhile resets the DO and replaces our 503
        // with a platform 500. Carry the failure through the gate, then let Registry handle it.
        const outcome = await state.blockConcurrencyWhile(async () => {
          try { return { ok: true as const, value: await fn({ db, storage: state.storage, group }) }; }
          catch (error) { return { ok: false as const, error }; }
        });
        if (!outcome.ok) throw outcome.error;
        return outcome.value;
      },
    });
  }
  fetch(request: Request) { return this.registry.fetch(request); }
  alarm() { return this.registry.alarm(); }
}
