import { DatabaseSync, type SQLInputValue } from 'node:sqlite';
import type { MetaDb, MetaResult, MetaStatement } from '../platform';

export type Schedule = <T>(fn: () => Promise<T>) => Promise<T>;
const immediate: Schedule = fn => fn();

/** One FIFO for every ordinary SQL operation and registry/alarm transaction. */
export class SqlQueue {
  private tail: Promise<unknown> = Promise.resolve();
  run: Schedule = fn => {
    const result = this.tail.then(fn);
    this.tail = result.catch(() => {}); // A failed job must not poison later jobs.
    return result;
  };
}

let savepoint = 0;
export async function atomic<T>(sqlite: DatabaseSync, fn: () => Promise<T>): Promise<T> {
  const name = `meta_${++savepoint}`;
  sqlite.exec(`SAVEPOINT ${name}`);
  try {
    const value = await fn();
    sqlite.exec(`RELEASE ${name}`);
    return value;
  } catch (error) {
    sqlite.exec(`ROLLBACK TO ${name}; RELEASE ${name}`);
    throw error;
  }
}

function sqlValue(value: unknown): SQLInputValue {
  if (value === null || typeof value === 'string' || typeof value === 'number' || typeof value === 'bigint' || value instanceof Uint8Array) return value;
  throw new TypeError('unsupported SQL bind value');
}

export class SqliteStatement implements MetaStatement {
  constructor(readonly sqlite: DatabaseSync, readonly sql: string, private readonly schedule: Schedule, private readonly values: SQLInputValue[] = []) {}
  bind(...values: unknown[]): SqliteStatement {
    return new SqliteStatement(this.sqlite, this.sql, this.schedule, values.map(sqlValue));
  }
  first<T = Record<string, unknown>>(): Promise<T | null> {
    return this.schedule(async () => (this.sqlite.prepare(this.sql).get(...this.values) as T | undefined) ?? null);
  }
  all<T = Record<string, unknown>>(): Promise<MetaResult<T>> {
    return this.schedule(async () => ({ results: this.sqlite.prepare(this.sql).all(...this.values) as T[], success: true, meta: {} }));
  }
  run(): Promise<MetaResult> { return this.schedule(async () => this.execute()); }
  execute(): MetaResult {
    const statement = this.sqlite.prepare(this.sql);
    if (statement.columns().length) {
      return { results: statement.all(...this.values), success: true, meta: { changes: 0 } };
    }
    const result = statement.run(...this.values);
    return { results: [], success: true, meta: { changes: Number(result.changes), last_row_id: Number(result.lastInsertRowid) } };
  }
}

/** Also used by in-memory tests; no second SQL implementation. */
export class SqliteDb implements MetaDb {
  constructor(readonly sqlite: DatabaseSync, private readonly schedule: Schedule = new SqlQueue().run) {}
  prepare(sql: string): SqliteStatement { return new SqliteStatement(this.sqlite, sql, this.schedule); }
  batch(statements: MetaStatement[]): Promise<MetaResult[]> {
    return this.schedule(() => atomic(this.sqlite, async () => statements.map(statement => {
      if (!(statement instanceof SqliteStatement) || statement.sqlite !== this.sqlite) throw new TypeError('foreign SQL statement');
      return statement.execute();
    })));
  }
  static exclusive(sqlite: DatabaseSync): SqliteDb { return new SqliteDb(sqlite, immediate); }
}
