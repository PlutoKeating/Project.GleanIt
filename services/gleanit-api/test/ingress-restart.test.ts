import { mkdtempSync, rmSync } from 'node:fs';
import { expect, it } from 'vitest';
import { openNodePlatform } from '../src/node/platform';
import { Registry } from '../src/registry';
import { agent, authority, fixture, publication, ref, source } from './helpers/ingress-contract';
import { ownerOf } from './helpers/roster';

it('rolls back a real SQLite second-row write failure, then reopens with lease and floor unchanged', async () => {
  const home = mkdtempSync('/tmp/opencode/gleanit-ingress-rollback-');
  let platform = await openNodePlatform(home);
  const owner = ownerOf('sqlite-ingress-failure');
  try {
    const f = await fixture(platform.runtime(owner), 'sqlite-ingress-failure');
    const now = Date.now();
    expect((await f.request(agent + '/lease', f.leaseBody(1, 0, now + 30000))).status).toBe(200);
    const p = publication(owner, f.tip);
    // heads is written first; failing receipt insertion must roll both back.
    await platform.db.prepare("CREATE TRIGGER fail_ingress_receipt BEFORE INSERT ON node_kv WHEN NEW.key LIKE '%:ingress-receipt:%' BEGIN SELECT RAISE(ABORT, 'synthetic failure'); END").run();
    expect((await f.request(f.path, p)).status).toBe(503);
    await platform.close(); platform = await openNodePlatform(home);
    const call = (path: string, body?: unknown) => new Registry(platform.runtime(owner)).fetch(new Request(`https://registry/${owner}/${path}${path.includes('?') ? '&' : '?'}authority=${authority}`, { method: body === undefined ? 'GET' : 'POST', body: body === undefined ? undefined : JSON.stringify(body) }));
    expect(await (await call(f.path)).json()).toMatchObject({ run_id: 1, latest: null, floor: null });
    expect((await call(f.path + '?run_id=1&seq=1')).status).toBe(404);
    await platform.db.prepare('DROP TRIGGER fail_ingress_receipt').run();
    expect((await call(f.path, p)).status).toBe(200);
    // Expire only the stored clock boundary, keeping the real lease and ingress state.
    await platform.runtime(owner).exclusive(async ({ storage }) => {
      const lease = await storage.get<Record<string, unknown>>(agent + ':lease');
      await storage.put(agent + ':lease', { ...lease, expires_at: 0 });
    }, true);
    await platform.db.prepare("CREATE TRIGGER fail_ingress_floor BEFORE INSERT ON node_kv WHEN NEW.key LIKE '%:ingress-heads' BEGIN SELECT RAISE(ABORT, 'synthetic failure'); END").run();
    expect((await call(agent + '/lease', f.leaseBody(2, 1, Date.now() + 30000))).status).toBe(503);
    await platform.close(); platform = await openNodePlatform(home);
    expect(await (await call(f.path)).json()).toMatchObject({ run_id: 1, latest: ref(p), floor: null });
    await platform.db.prepare('DROP TRIGGER fail_ingress_floor').run();
    expect((await call(agent + '/lease', f.leaseBody(2, 1, Date.now() + 30000))).status).toBe(200);
    expect(await (await call(`${agent}/ingress/${source}`)).json()).toMatchObject({ run_id: 2, floor: ref(p), latest: null });
  } finally { await platform.close(); rmSync(home, { recursive: true, force: true }); }
});
