// 云端只存账号、设备登记、删除墓碑与回执；任何表都不允许出现正文/记忆/聊天/附件列。
import { readFileSync, mkdtempSync, rmSync } from "node:fs";
import { fileURLToPath, URL } from "node:url";
import { describe, expect, it } from "vitest";
import { openMigratedD1 } from "./helpers/sqlite-d1";
import { openNodePlatform } from '../src/node/platform';

const TABLES = ["accounts", "devices", "deleted_subs", "deletion_receipts", "revoked_device_keys", "registry_anchors", "agent_ratings"] as const;

const EXPECTED: Record<(typeof TABLES)[number], string[]> = {
  // 没有账号列：评分认不出是谁给的。
  agent_ratings: ['spent','agent','season','score','reasons'],
  registry_anchors: ['sub_hash','agent_id','root_key'],
  accounts: ["sub_hash", "status", "created_at"],
  devices: ["sub_hash", "device_id", "platform", "public_key", "display_name", "created_at", "last_seen", "revoked_at"],
  deleted_subs: ["sub_hash", "deleted_at"],
  deletion_receipts: ["sub_hash", "deleted_at", "kind", "state", "version"],
  revoked_device_keys: ["sub_hash", "key_fingerprint", "revoked_at"],
};

const FORBIDDEN = /payload|content|body|message|text|title|note|memory|conscience|chat|prompt|response|attachment|blob|history/i;

describe("D1 schema 不存用户 payload", () => {
  it("各表的列与任务约定完全一致", () => {
    const { sqlite } = openMigratedD1();
    expect(sqlite.prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name").all().map(row => row.name)).toEqual([...TABLES].sort());
    for (const table of TABLES) {
      const columns = (
        sqlite.prepare(`PRAGMA table_info('${table}')`).all() as { name: string }[]
      ).map((row) => row.name);
      expect(columns, table).toEqual(EXPECTED[table]);
    }
    sqlite.close();
  });

  it("没有 payload/content/记忆/聊天/附件一类列", () => {
    const { sqlite } = openMigratedD1();
    for (const table of TABLES) {
      const columns = (sqlite.prepare(`PRAGMA table_info('${table}')`).all() as { name: string }[]).map((row) => row.name);
      for (const column of columns) expect(column, `${table}.${column}`).not.toMatch(FORBIDDEN);
    }
    sqlite.close();
  });

  it("迁移脚本本身不包含正文列", () => {
    const sql = readFileSync(fileURLToPath(new URL("../migrations/0000_meta.sql", import.meta.url)), "utf8");
    const createColumns = [...sql.matchAll(/^\s{2}([a-z_]+)\s+(?:TEXT|INTEGER|BLOB|REAL)/gim)].map((m) => m[1] ?? "");
    expect(createColumns.length).toBeGreaterThan(0);
    for (const column of createColumns) expect(column).not.toMatch(FORBIDDEN);
  });
  it('Node adapter adds only migration digests, public metadata KV and retry alarms', async () => {
    const home = mkdtempSync('/tmp/opencode/gleanit-schema-');
    const platform = await openNodePlatform(home);
    try {
      const expected = { ...EXPECTED, node_migrations: ['name', 'digest'], node_kv: ['owner', 'key', 'value'], node_alarms: ['owner', 'at'] };
      const names = (await platform.db.prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name").all<{ name: string }>()).results.map(row => row.name);
      expect(names).toEqual(Object.keys(expected).sort());
      for (const [table, columns] of Object.entries(expected)) {
        const actual = (await platform.db.prepare(`PRAGMA table_info('${table}')`).all<{ name: string }>()).results.map(row => row.name);
        expect(actual).toEqual(columns);
        for (const name of actual) expect(name).not.toMatch(FORBIDDEN);
      }
    } finally { await platform.close(); rmSync(home, { recursive: true, force: true }); }
  });
});
