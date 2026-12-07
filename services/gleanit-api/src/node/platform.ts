import { createHash } from 'node:crypto';
import { chmodSync, mkdirSync, readFileSync } from 'node:fs';
import { isAbsolute, join } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { URL } from 'node:url';
import type { RegistryBinding, RegistryRuntime } from '../platform';
import { Registry } from '../registry';
import { expireDiscovery } from '../discovery';
import { resumeDeletion } from '../deletion';
import { SqliteDb, SqlQueue, atomic } from './sqlite';
import { SqliteStorage } from './storage';

export async function openNodePlatform(home: string) {
  if (!home || !isAbsolute(home)) throw new Error('GLEANIT_HOME must be an explicit absolute path');
  mkdirSync(home, { recursive: true, mode: 0o700 });
  chmodSync(home, 0o700);
  const lock = new DatabaseSync(join(home, 'instance.sqlite'), { allowExtension: false });
  let sqlite: DatabaseSync | undefined;
  try {
    chmodSync(join(home, 'instance.sqlite'), 0o600);
    // Rollback-journal locking is held for the process lifetime; the OS releases it on crash.
    lock.exec('PRAGMA busy_timeout=0; PRAGMA locking_mode=EXCLUSIVE; BEGIN EXCLUSIVE; CREATE TABLE IF NOT EXISTS instance (id INTEGER)');
    sqlite = new DatabaseSync(join(home, 'metadata.sqlite'), { allowExtension: false });
    chmodSync(join(home, 'metadata.sqlite'), 0o600);
    sqlite.exec('PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA busy_timeout=5000; PRAGMA foreign_keys=ON; PRAGMA trusted_schema=OFF');
    const connection = sqlite;
    await atomic(connection, async () => {
      connection.exec('CREATE TABLE IF NOT EXISTS node_migrations (name TEXT PRIMARY KEY, digest TEXT NOT NULL)');
      const dir = new URL('../../migrations/', import.meta.url);
      for (const name of ['0000_meta.sql', '0001_revoked_device_keys.sql', '0002_revoked_key_aliases.sql', '0003_registry_anchors.sql']) {
        const sql = readFileSync(new URL(name, dir), 'utf8');
        const digest = createHash('sha256').update(sql).digest('hex');
        const old = connection.prepare('SELECT digest FROM node_migrations WHERE name=?').get(name);
        if (old) { if (old.digest !== digest) throw new Error(`migration digest mismatch: ${name}`); }
        else {
          connection.exec(sql);
          connection.prepare('INSERT INTO node_migrations VALUES (?,?)').run(name, digest);
        }
      }
      connection.exec(`CREATE TABLE IF NOT EXISTS node_kv (owner TEXT NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL, PRIMARY KEY(owner,key));
        CREATE TABLE IF NOT EXISTS node_alarms (owner TEXT PRIMARY KEY, at INTEGER NOT NULL);`);
    });
    const queue = new SqlQueue();
    let closed = false;
    let closing: Promise<void> | undefined;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const retries = new Map<string, { at: number; delay: number }>();
    const refreshTimer = () => {
      clearTimeout(timer);
      if (closed) return;
      const rows = connection.prepare('SELECT owner,at FROM node_alarms').all();
      const owners = new Set(rows.map(row => String(row.owner)));
      for (const owner of retries.keys()) if (!owners.has(owner)) retries.delete(owner);
      const next = rows.reduce((min, row) => Math.min(min, Math.max(Number(row.at), retries.get(String(row.owner))?.at ?? 0)), Infinity);
      if (next === Infinity) return;
      const consume = () => {
        void queue.run(async () => {
          if (closed) return;
          const due = connection.prepare('SELECT owner FROM node_alarms WHERE at<=? ORDER BY at,owner').all(Date.now())
            .filter(row => (retries.get(String(row.owner))?.at ?? 0) <= Date.now()).slice(0, 48);
          for (const row of due) {
            const owner = String(row.owner);
            try {
              const storage = new SqliteStorage(connection, owner);
              if (!await resumeDeletion({ db: SqliteDb.exclusive(connection), storage })) await expireDiscovery(storage);
              retries.delete(owner);
            } catch {
              // Rollback preserves the due alarm and its KV; retry without logging metadata.
              const delay = Math.min((retries.get(owner)?.delay ?? 500) * 2, 30_000);
              retries.set(owner, { at: Date.now() + delay, delay });
              console.error('metadata alarm failed; retry scheduled');
            }
          }
          refreshTimer();
        }).catch(() => {
          console.error('metadata alarm scan failed; retry scheduled');
          if (!closed) { timer = setTimeout(consume, 1000); timer.unref(); }
        });
      };
      timer = setTimeout(consume, Math.max(1, Math.min(next - Date.now(), 2147483647)));
      timer.unref();
    };
    const schedule: SqlQueue['run'] = fn => closed ? Promise.reject(new Error('metadata platform closed')) : queue.run(async () => {
      try { return await fn(); } finally { refreshTimer(); }
    });
    const db = new SqliteDb(connection, schedule);
    // Already inside the global SQL queue: never enqueue another account/room task.
    const group = (request: Request): Promise<Response> => {
      const [, kind, authority, room] = new URL(request.url).pathname.split('/');
      if (kind !== 'group') return Promise.resolve(new Response(null, { status: 403 }));
      return new Registry({ exclusive: fn => fn({ db: SqliteDb.exclusive(connection), storage: new SqliteStorage(connection, `group:${authority}:${room}`) }) }).fetch(request);
    };
    const runtime = (owner: string): RegistryRuntime => ({
      exclusive: (fn, durableSteps = false) => schedule(() => {
        const run = () => fn({ db: SqliteDb.exclusive(connection), storage: new SqliteStorage(connection, owner), group });
        return durableSteps ? run() : atomic(connection, run);
      }),
    });
    const registry: RegistryBinding = { fetch: (owner, request) => {
      const path = new URL(request.url).pathname;
      if (path.split('/')[1] !== owner) return Promise.resolve(new Response(null, { status: 403 }));
      return new Registry(runtime(owner)).fetch(request);
    } };
    refreshTimer();
    return {
      home, db, runtime, registry,
      close(): Promise<void> {
        if (closing) return closing;
        closed = true;
        clearTimeout(timer);
        closing = queue.run(async () => { connection.close(); lock.close(); });
        return closing;
      },
    };
  } catch (error) {
    sqlite?.close();
    lock.close();
    throw error;
  }
}
