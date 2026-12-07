import { mkdtempSync, rmSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { afterEach, expect, it } from 'vitest';
import { openNodePlatform } from '../src/node/platform';

const homes: string[] = [];
const platforms: Awaited<ReturnType<typeof openNodePlatform>>[] = [];
const open = async (home = mkdtempSync('/tmp/opencode/gleanit-meta-')) => {
  if (!homes.includes(home)) homes.push(home);
  const platform = await openNodePlatform(home);
  platforms.push(platform);
  return platform;
};
afterEach(async () => {
  for (const platform of platforms.splice(0)) await platform.close();
  for (const home of homes.splice(0)) rmSync(home, { recursive: true, force: true });
});

it('persists migrations exactly once, validates digests and keeps a private home', async () => {
  const p = await open();
  const before = await p.db.prepare('SELECT * FROM node_migrations ORDER BY name').all();
  expect(before.results).toHaveLength(4);
  expect(statSync(p.home).mode & 0o777).toBe(0o700);
  expect(await p.db.prepare('PRAGMA journal_mode').first()).toEqual({ journal_mode: 'wal' });
  expect(await p.db.prepare('PRAGMA synchronous').first()).toEqual({ synchronous: 2 });
  expect(await p.db.prepare('PRAGMA busy_timeout').first()).toEqual({ timeout: 5000 });
  await p.db.prepare("INSERT INTO accounts VALUES ('synthetic','active',1)").run();
  await p.close();
  const again = await open(p.home);
  expect(await again.db.prepare('SELECT * FROM node_migrations ORDER BY name').all()).toEqual(before);
  expect(await again.db.prepare('SELECT status FROM accounts').first()).toEqual({ status: 'active' });
  await again.db.prepare("UPDATE node_migrations SET digest='tampered'").run();
  await again.close();
  await expect(open(p.home)).rejects.toThrow(/migration.*digest/i);
});

it('rolls back batches, owner KV, nested savepoints and alarms together', async () => {
  const p = await open();
  await expect(p.db.batch([
    p.db.prepare("INSERT INTO accounts VALUES ('rollback','active',1)"),
    p.db.prepare('INSERT INTO missing VALUES (1)'),
  ])).rejects.toThrow();
  expect(await p.db.prepare('SELECT * FROM accounts').first()).toBeNull();
  await expect(p.runtime('one').exclusive(async ({ db, storage }) => {
    await db!.prepare("INSERT INTO accounts VALUES ('rollback','active',1)").run();
    await storage.put('x', 1);
    await storage.setAlarm(123);
    throw new Error('rollback');
  })).rejects.toThrow('rollback');
  await p.runtime('one').exclusive(async ({ storage }) => {
    expect(await storage.get('x')).toBeUndefined();
    expect(await storage.getAlarm()).toBeNull();
    await storage.put({ 'p:a': 1, 'p:b': 2, 'p:c': 3, 'q:a': 4 });
    await expect(storage.transaction(async tx => {
      await tx.put('p:a', 9);
      throw new Error('nested');
    })).rejects.toThrow('nested');
    expect(await storage.get(['p:a', 'absent'])).toEqual(new Map([['p:a', 1]]));
    expect(await storage.list({ prefix: 'p:', startAfter: 'p:a', end: 'p:c', limit: 1 })).toEqual(new Map([['p:b', 2]]));
  });
  await p.runtime('two').exclusive(async ({ storage }) => {
    expect((await storage.list()).size).toBe(0);
  });
});

it('ordinary SQL and other owners cannot join an awaiting registry transaction', async () => {
  const p = await open();
  let release!: () => void;
  let entered!: () => void;
  const gate = new Promise<void>(r => { release = r; });
  const ready = new Promise<void>(r => { entered = r; });
  const first = p.runtime('one').exclusive(async ({ db }) => {
    await db!.prepare("INSERT INTO accounts VALUES ('rollback','active',1)").run();
    entered();
    await gate;
    throw new Error('rollback');
  });
  const rejected = expect(first).rejects.toThrow('rollback');
  await ready;
  const second = p.db.prepare("INSERT INTO accounts VALUES ('kept','active',1)").run();
  const third = p.runtime('two').exclusive(({ storage }) => storage.put('kept', true));
  release();
  await Promise.all([rejected, second, third]);
  expect((await p.db.prepare('SELECT sub_hash FROM accounts').all()).results).toEqual([{ sub_hash: 'kept' }]);
  await p.runtime('two').exclusive(async ({ storage }) => expect(await storage.get('kept')).toBe(true));
});

it('refuses a second instance and releases the lock on close', async () => {
  const p = await open();
  await expect(open(p.home)).rejects.toThrow(/locked|busy/i);
  await p.close();
  const next = await open(p.home);
  expect(next.home).toBe(p.home);
  expect(statSync(join(p.home, 'metadata.sqlite')).mode & 0o777).toBe(0o600);
});

it('expires persisted discovery without requests after restart; failed alarm rolls back and retries', async () => {
  const p = await open();
  const due = Date.now() - 100;
  const ttl = `ttl:${String(due).padStart(16, '0')}:synthetic-presence`;
  await p.runtime('alarm-owner').exclusive(async ({ storage }) => {
    await storage.put({ 'synthetic-presence': { expires: due }, [ttl]: 'synthetic-presence' });
    await storage.setAlarm(due);
  });
  await p.db.prepare("CREATE TRIGGER fail_alarm BEFORE DELETE ON node_kv BEGIN SELECT RAISE(ABORT, 'alarm failure'); END").run();
  await p.close();
  const next = await open(p.home);
  await new Promise(r => setTimeout(r, 50));
  expect(await next.db.prepare('SELECT * FROM node_alarms').first()).not.toBeNull();
  expect((await next.db.prepare('SELECT * FROM node_kv').all()).results).toHaveLength(2);
  await next.db.prepare('DROP TRIGGER fail_alarm').run();
  await expect.poll(async () => (await next.db.prepare('SELECT * FROM node_alarms').all()).results, { timeout: 5000 }).toEqual([]);
  expect((await next.db.prepare('SELECT * FROM node_kv').all()).results).toEqual([]);
});

it('purge cancels pending alarms without timer resurrection and isolates owners', async () => {
  const p = await open();
  const owner = 'ab'.repeat(32);
  await p.runtime(owner).exclusive(async ({ storage }) => { await storage.put('x', 1); await storage.setAlarm(Date.now() + 50); });
  await p.runtime('bystander').exclusive(({ storage }) => storage.put('x', 2));
  expect((await p.registry.fetch(owner, new Request(`https://registry/${owner}/delete`, { method: 'DELETE' }))).status).toBe(200);
  await new Promise(r => setTimeout(r, 100));
  expect((await p.db.prepare('SELECT * FROM node_alarms').all()).results).toEqual([]);
  expect((await p.db.prepare('SELECT owner FROM node_kv').all()).results).toEqual([{ owner: 'bystander' }]);
});

it('every close caller waits for accepted registry work to commit', async () => {
  const p = await open();
  let release!: () => void;
  let entered!: () => void;
  const gate = new Promise<void>(r => { release = r; });
  const ready = new Promise<void>(r => { entered = r; });
  const write = p.runtime('shutdown').exclusive(async ({ storage }) => {
    await storage.put('committed', true);
    entered();
    await gate;
  });
  await ready;
  const first = p.close();
  let secondFinished = false;
  const second = p.close().then(() => { secondFinished = true; });
  await Promise.resolve();
  const finishedEarly = secondFinished;
  release();
  await Promise.all([first, second, write]);
  expect(finishedEarly).toBe(false);
  const reopened = await open(p.home);
  await reopened.runtime('shutdown').exclusive(async ({ storage }) => expect(await storage.get('committed')).toBe(true));
});
