import type { DatabaseSync } from 'node:sqlite';
import type { RegistryStorage, RegistryTransaction } from '../platform';
import { atomic } from './sqlite';

/** Only constructed inside the platform's exclusive queue callback. */
export class SqliteStorage implements RegistryStorage {
  constructor(private readonly sqlite: DatabaseSync, private readonly owner: string) {}
  get<T = unknown>(key: string): Promise<T | undefined>;
  get<T = unknown>(keys: string[]): Promise<Map<string, T>>;
  async get<T = unknown>(key: string | string[]): Promise<T | undefined | Map<string, T>> {
    if (Array.isArray(key)) {
      const values = new Map<string, T>();
      for (const k of key) { const v = await this.get<T>(k); if (v !== undefined) values.set(k, v); }
      return values;
    }
    const row = this.sqlite.prepare('SELECT value FROM node_kv WHERE owner=? AND key=?').get(this.owner, key);
    return row ? JSON.parse(String(row.value)) as T : undefined;
  }
  put<T>(key: string, value: T): Promise<void>;
  put(entries: Record<string, unknown>): Promise<void>;
  async put(key: string | Record<string, unknown>, value?: unknown): Promise<void> {
    const entries = typeof key === 'string' ? [[key, value] as const] : Object.entries(key);
    await atomic(this.sqlite, async () => {
      for (const [k, v] of entries) {
        const json = JSON.stringify(v);
        if (json === undefined) throw new TypeError('registry values must be JSON');
        this.sqlite.prepare('INSERT INTO node_kv VALUES (?,?,?) ON CONFLICT(owner,key) DO UPDATE SET value=excluded.value').run(this.owner, k, json);
      }
    });
  }
  async list<T = unknown>(options: { prefix?: string; startAfter?: string; end?: string; limit?: number } = {}): Promise<Map<string, T>> {
    const { prefix = '', startAfter, end, limit = 2147483647 } = options;
    if (!Number.isInteger(limit) || limit < 1) throw new RangeError('invalid list limit');
    const rows = this.sqlite.prepare(`SELECT key,value FROM node_kv WHERE owner=?
      AND substr(key,1,length(?))=? AND (? IS NULL OR key>?) AND (? IS NULL OR key<?)
      ORDER BY key COLLATE BINARY LIMIT ?`).all(this.owner, prefix, prefix, startAfter ?? null, startAfter ?? null, end ?? null, end ?? null, limit);
    return new Map(rows.map(row => [String(row.key), JSON.parse(String(row.value)) as T]));
  }
  delete(key: string): Promise<boolean>;
  delete(keys: string[]): Promise<number>;
  async delete(key: string | string[]): Promise<boolean | number> {
    const keys = typeof key === 'string' ? [key] : key;
    let deleted = 0;
    await atomic(this.sqlite, async () => {
      for (const k of keys) deleted += Number(this.sqlite.prepare('DELETE FROM node_kv WHERE owner=? AND key=?').run(this.owner, k).changes);
    });
    return typeof key === 'string' ? deleted > 0 : deleted;
  }
  async deleteAll(): Promise<void> { this.sqlite.prepare('DELETE FROM node_kv WHERE owner=?').run(this.owner); }
  transaction<T>(fn: (storage: RegistryTransaction) => Promise<T>): Promise<T> { return atomic(this.sqlite, () => fn(this)); }
  async getAlarm(): Promise<number | null> {
    const row = this.sqlite.prepare('SELECT at FROM node_alarms WHERE owner=?').get(this.owner);
    return row ? Number(row.at) : null;
  }
  async setAlarm(time: number): Promise<void> {
    if (!Number.isSafeInteger(time) || time < 0) throw new RangeError('invalid alarm time');
    this.sqlite.prepare('INSERT INTO node_alarms VALUES (?,?) ON CONFLICT(owner) DO UPDATE SET at=excluded.at').run(this.owner, time);
  }
  async deleteAlarm(): Promise<void> { this.sqlite.prepare('DELETE FROM node_alarms WHERE owner=?').run(this.owner); }
}
