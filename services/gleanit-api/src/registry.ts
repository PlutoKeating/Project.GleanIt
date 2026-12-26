import type { Context } from "hono";
import type { AppEnv } from "./app";
import { subHash } from "./causally";
import { discovery, expireDiscovery } from "./discovery";
import { parseStrictJson, readCappedBody } from "./http";
import type { RegistryRuntime, RegistryScope } from './platform';
import { checkSignature, fields, hex, uint, uuid, emptyHead, index, transition, type Head, type Member } from "./roster";
import { enroll, pairings } from './onboarding';
import { beginDeletion, DELETE_INTENT, resumeDeletion } from './deletion';
import { accountMetadata } from './account-metadata';
import { admit, BALLOT, count } from './standing';

const json = (body: unknown, status = 200) =>
  Response.json(body, { status, headers: { "Cache-Control": "no-store" } });
const error = (detail: string, status: number) => json({ detail }, status);

export async function registryRoute(c: Context<AppEnv>) {
  const agent = c.req.param("agent");
  if (!uuid(agent)) return error("invalid agent", 400);
  const ns = c.env.DEVICE_REGISTRY;
  if (!ns) return error("registry unavailable", 503);
  const owner = await subHash(c.get("auth").sub);
  const action = new URL(c.req.url).pathname.split("/").at(-1);
  const after = c.req.query("after") ?? "0";
  if (!/^\d{1,16}$/.test(after) || !uint(Number(after))) return error("invalid cursor", 400);
  // Construct an internal request; never forward caller-supplied headers or dispatch paths.
  const body = c.req.method === "POST" ? await readCappedBody(c.req.raw, 4096) : undefined;
  if (body === null) return error("request too large", 413);
  return ns.fetch(owner, new Request(`https://registry/${owner}/${agent}/${action}?after=${after}`, { method: c.req.method, body }));
}

/** One serialized metadata writer per account, separate immutable chain and fence per agent. */
export class Registry {
  constructor(private readonly runtime: RegistryRuntime) {}

  async fetch(req: Request): Promise<Response> {
    try {
      return await this.runtime.exclusive(scope => this.handle(req, scope), true);
    } catch {
      // Individual writes/batches are atomic; earlier durable steps survive failure.
      return error('registry unavailable', 503);
    }
  }

  alarm(): Promise<void> {
    return this.runtime.exclusive(async scope => {
      if (!await resumeDeletion(scope)) await expireDiscovery(scope.storage);
    }, true);
  }

  private async handle(req: Request, scope: RegistryScope): Promise<Response> {
    const { db, storage: store } = scope;
    const url = new URL(req.url);
    const [, owner, agent, action, pairing] = url.pathname.split("/");
    if (owner === BALLOT && req.method === 'POST') return count(req, scope);
    if (!hex(owner, 32)) return error("invalid registry address", 400);
    // Must be INSIDE the same serialization gate as purge, including after eviction.
    if (!db) return error("deletion state unavailable", 503);
    if (agent === 'delete' && req.method === 'DELETE') {
      await beginDeletion(scope, owner, Date.now());
      return json({ state: 'complete' });
    }
    if (await store.get(DELETE_INTENT) || await db.prepare('SELECT 1 FROM deleted_subs WHERE sub_hash=?').bind(owner).first()) return error('account deleted', 410);
    if (agent === 'metadata') return accountMetadata(req, owner, db);
    if (agent === 'standing' && action && req.method === 'POST') return admit(scope, action, url.searchParams.get('ticket'));
    const A = url.searchParams.get('authority');
    if (agent === 'default') return hex(A, 32) ? enroll(req, scope, owner, A) : error('invalid authority', 400);
    if (!uuid(agent)) return error('invalid registry address', 400);
    const enrollment = await store.get<{ state: string }>('default');
    if (enrollment?.state === 'pending') return error('enrollment_pending', 409);
    const pin = await db.prepare(
      `SELECT root_key FROM registry_anchors WHERE sub_hash=? AND agent_id=?
      AND NOT EXISTS(SELECT 1 FROM deleted_subs WHERE sub_hash=?)`,
    )
      .bind(owner, agent, owner)
      .first<{ root_key: string }>();
    if (!pin) return error("independent anchor required", 403);
    const prefix = `${agent}:`;
    const headKey = prefix + "head";
    const head = (await store.get<Head>(headKey)) ?? emptyHead(pin.root_key);
    if (!hex(head.commitment, 32)) return error('invalid roster state', 409);
    if (head.root !== pin.root_key) return error("root mismatch", 409);
    if (action === 'pairings') return hex(A, 32) && pairing ? pairings(req, scope, owner, agent, pairing, A, head) : error('invalid authority', 400);
    if (req.method === "GET" && action === "roster") {
      const after = Number(url.searchParams.get("after") ?? 0);
      const log = prefix + "log:";
      const entries = await store.list({ prefix: log, startAfter: log + index(after), limit: 64 });
      return json({
        height: head.height,
        tip: head.tip,
        entries: [...entries.values()],
        freshness: "global_latest_unknown",
      });
    }
    if (req.method !== "POST") return error("not found", 404);
    let body: unknown;
    try {
      body = parseStrictJson(await req.text());
    } catch {
      return error("invalid JSON", 400);
    }
    if (action === "discovery" || action === "rendezvous")
      return discovery(store, owner, agent, head.tip, action, body);
    if (action === "roster") {
      const change = await transition(store, owner, agent, head, body);
      if (change instanceof Response) return change;
      const { e } = change;
      await store.put(change.writes);
      return json({ height: e.height, tip: e.tip, freshness: "global_latest_unknown" });
    }
    return error("not found", 404);
  }
}
