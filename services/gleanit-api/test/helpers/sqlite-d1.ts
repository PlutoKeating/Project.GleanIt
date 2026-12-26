// In-memory fixture using the production Node SQL adapter; Cloudflare uses real D1.
// 直接执行 migrations/0000_meta.sql，而不是按语句打补丁，这样表结构、约束与索引都按真实 SQL 验证。
import { readFileSync, readdirSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";
import { URL } from "node:url";

import { SqliteDb as SqliteD1 } from '../../src/node/sqlite';
import type { MetaStatement } from '../../src/platform';
import type { MetaDb, RegistryBinding } from '../../src/platform';
import { Registry } from '../../src/registry';
import { SqliteStorage } from '../../src/node/storage';
export { SqliteD1 };

export function registryFor(sqlite: DatabaseSync, db: MetaDb, seed?: string): RegistryBinding {
  sqlite.exec('CREATE TABLE IF NOT EXISTS node_kv (owner TEXT,key TEXT,value TEXT,PRIMARY KEY(owner,key)); CREATE TABLE IF NOT EXISTS node_alarms (owner TEXT PRIMARY KEY,at INTEGER)');
  return { fetch: (owner, request) => new Registry({ exclusive: fn => fn({ db, storage: new SqliteStorage(sqlite, owner), seed }) }).fetch(request) };
}

export const MIGRATIONS_DIR = new URL("../../migrations/", import.meta.url);

/** 按文件名顺序列出全部 additive 迁移。 */
export function migrationNames(): string[] {
  return readdirSync(MIGRATIONS_DIR)
    .filter((name) => name.endsWith(".sql"))
    .sort();
}

export function applyMigration(sqlite: DatabaseSync, name: string): void {
  sqlite.exec(readFileSync(new URL(`../../migrations/${name}`, import.meta.url), "utf8"));
}

/** 打开内存库并按顺序应用迁移；可以只应用前缀，用来测试 additive 迁移。 */
export function openD1WithMigrations(names = migrationNames()): { sqlite: DatabaseSync; d1: SqliteD1 } {
  const sqlite = new DatabaseSync(":memory:");
  for (const name of names) applyMigration(sqlite, name);
  return { sqlite, d1: new SqliteD1(sqlite) };
}

/** 打开内存库并应用全部迁移。 */
export function openMigratedD1(): { sqlite: DatabaseSync; d1: SqliteD1 } {
  return openD1WithMigrations();
}

/** 空库：模拟迁移未执行/表缺失，用来证明路由不把失败当成功。 */
export function openEmptyD1(): { sqlite: DatabaseSync; d1: SqliteD1 } {
  const sqlite = new DatabaseSync(":memory:");
  return { sqlite, d1: new SqliteD1(sqlite) };
}

/** 批量写入失败（模拟 D1 不可用或事务回滚）。 */
export class FailingBatchD1 extends SqliteD1 {
  failNext = false;

  override async batch(statements: MetaStatement[]) {
    if (this.failNext) {
      this.failNext = false;
      throw new Error("d1 unavailable");
    }
    return super.batch(statements);
  }
}

export function count(
  sqlite: DatabaseSync,
  table: "accounts" | "devices" | "deleted_subs" | "deletion_receipts" | "revoked_device_keys",
): number {
  const row = sqlite.prepare(`SELECT count(*) AS n FROM ${table}`).get() as { n: number } | undefined;
  return Number(row?.n ?? 0);
}
