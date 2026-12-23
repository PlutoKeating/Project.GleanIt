import { Registry } from '../../src/registry';
import type { MetaStatement, RegistryScope, RegistryStorage } from '../../src/platform';
import { enrollment, ownerOf } from './roster';

export const enrollmentSteps = ['pending', 'anchor', 'registered'] as const;
export const deletionSteps = ['intent', 'batch', 'purge', 'complete', 'cleanup'] as const;
function assert(value: unknown, label: string): asserts value { if (!value) throw new Error(label); }

export async function consumedAlarmContract(scope: RegistryScope) {
  await scope.storage.put('delete-intent', { owner: ownerOf('consumed-alarm'), at: Date.now() });
  // A platform has consumed the firing alarm; a failed handler must persist another.
  await scope.storage.deleteAlarm();
  const failed: RegistryScope = { ...scope, db: { prepare: sql => scope.db!.prepare(sql), batch: async () => { throw new Error('synthetic database outage'); } } };
  const registry = new Registry({ exclusive: fn => fn(failed) });
  let rejected = false;
  try { await registry.alarm(); } catch { rejected = true; }
  return { rejected, intent: !!await scope.storage.get('delete-intent'), retry: await scope.storage.getAlarm() !== null };
}

/** Faults occur AFTER a real durable operation; no fake DB/DO storage or substituted business. */
function faultScope(scope: RegistryScope, step: string): RegistryScope {
  let fired = false;
  const crash = (label: string) => { if (!fired && step === label) { fired = true; throw new Error('synthetic lost reply after ' + label); } };
  const storage = new Proxy(scope.storage, { get(target, name) {
    if (name === 'put') return async (...args: unknown[]) => {
      await Reflect.apply(target.put, target, args);
      const values = args[0];
      if (values === 'default') crash('pending');
      if (values && typeof values === 'object' && 'default' in values) crash('registered');
    };
    if (name === 'transaction') return async (fn: Parameters<RegistryStorage['transaction']>[0]) => {
      const before = await target.get('delete-intent');
      const value = await target.transaction(fn);
      const after = await target.get('delete-intent');
      if (!before && after) crash('intent');
      if (before && !after) crash('cleanup');
      return value;
    };
    if (name === 'delete') return async (...args: Parameters<RegistryStorage['delete']>) => {
      const result = await Reflect.apply(target.delete, target, args); crash('purge'); return result;
    };
    const value = Reflect.get(target, name); return typeof value === 'function' ? value.bind(target) : value;
  } });
  const originals = new WeakMap<MetaStatement, MetaStatement>();
  const statement = (inner: MetaStatement, sql: string): MetaStatement => {
    const wrapped: MetaStatement = {
    bind: (...values) => statement(inner.bind(...values), sql), first: () => inner.first(), all: () => inner.all(),
    run: async () => { const result = await inner.run(); if (sql.startsWith('INSERT OR IGNORE INTO registry_anchors')) crash('anchor'); if (sql.startsWith("UPDATE deletion_receipts SET state='complete'")) crash('complete'); return result; },
    };
    originals.set(wrapped, inner);
    return wrapped;
  };
  return { storage, db: {
    prepare: sql => statement(scope.db!.prepare(sql), sql),
    batch: async statements => { const results = await scope.db!.batch(statements.map(s => originals.get(s)!)); crash('batch'); return results; },
  } };
}

export async function onboardingCrashContract(scope: RegistryScope, enrollStep: string, deleteStep: string | null, suffix: string) {
  const owner = ownerOf('crash-' + suffix), authority = 'cd'.repeat(32), request = enrollment('crash-' + suffix, authority);
  const runtime = (s: RegistryScope) => ({ exclusive: async <T>(fn: (scope: RegistryScope) => Promise<T>) => fn(s) });
  const call = (registry: Registry, path: string, method = 'GET', body?: unknown) => registry.fetch(new Request(`https://registry/${owner}/${path}?authority=${authority}`, { method, body: body === undefined ? undefined : JSON.stringify(body) }));
  const broken = new Registry(runtime(faultScope(scope, enrollStep)));
  assert((await call(broken, 'default', 'POST', request)).status === 503, 'enrollment fault must surface');
  const fresh = new Registry(runtime(scope));
  const pending = await (await call(fresh, 'default')).json() as { state: string };
  assert(pending.state === (enrollStep === 'registered' ? 'registered' : 'pending'), 'durable enrollment state');
  if (enrollStep !== 'registered') assert((await call(fresh, request.agent_id + '/discovery', 'POST', {})).status === 409, 'pending must not accept discovery');
  if (deleteStep === null) {
    assert((await call(fresh, 'default', 'POST', request)).status === 200, 'exact retry recovers');
    assert((await call(fresh, 'default', 'POST', request)).status === 200, 'lost success reply is idempotent');
  } else {
    const deleting = new Registry(runtime(faultScope(scope, deleteStep)));
    assert((await call(deleting, 'delete', 'DELETE')).status === 503, 'deletion fault must surface');
    if (deleteStep !== 'cleanup') {
      assert(await scope.storage.get('delete-intent'), 'intent must survive');
      assert(await scope.storage.getAlarm() !== null, 'retry alarm must survive');
    }
    assert((await call(fresh, 'default', 'POST', request)).status === 410, 'no registration after fence');
    assert((await call(fresh, 'status')).status === 410, 'all ordinary requests fenced');
    await fresh.alarm();
    assert((await scope.storage.list()).size === 0, 'purge all account state');
    assert(await scope.storage.getAlarm() === null, 'complete clears alarm');
    const receipt = await scope.db!.prepare('SELECT state FROM deletion_receipts WHERE sub_hash=?').bind(owner).first<{ state: string }>();
    assert(receipt?.state === 'complete', 'complete receipt durable');
    assert(!await scope.db!.prepare('SELECT 1 FROM registry_anchors WHERE sub_hash=?').bind(owner).first(), 'anchor never resurrects');
    assert((await call(fresh, 'default', 'POST', request)).status === 410, 'D1 tombstone fences after cleanup');
  }
  return { enrollment: enrollStep, deletion: deleteStep, ok: true };
}
