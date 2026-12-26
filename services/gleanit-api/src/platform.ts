/** The metadata business consumes only these operations, never platform handles. */
export interface MetaResult<T = Record<string, unknown>> {
  results: T[];
  success: boolean;
  meta: { changes?: number; last_row_id?: number };
}
export interface MetaStatement {
  bind(...values: unknown[]): MetaStatement;
  first<T = Record<string, unknown>>(): Promise<T | null>;
  all<T = Record<string, unknown>>(): Promise<MetaResult<T>>;
  run(): Promise<MetaResult>;
}
export interface MetaDb {
  prepare(sql: string): MetaStatement;
  batch(statements: MetaStatement[]): Promise<MetaResult[]>;
}
export interface RegistryBinding {
  fetch(owner: string, request: Request): Promise<Response>;
}
export interface RegistryTransaction {
  get<T = unknown>(key: string): Promise<T | undefined>;
  get<T = unknown>(keys: string[]): Promise<Map<string, T>>;
  put<T>(key: string, value: T): Promise<void>;
  put(entries: Record<string, unknown>): Promise<void>;
  list<T = unknown>(options?: { prefix?: string; startAfter?: string; end?: string; limit?: number }): Promise<Map<string, T>>;
  delete(key: string): Promise<boolean>;
  delete(keys: string[]): Promise<number>;
  getAlarm(): Promise<number | null>;
  setAlarm(time: number): Promise<void>;
  deleteAlarm(): Promise<void>;
}
export interface RegistryStorage extends RegistryTransaction {
  deleteAll(): Promise<void>;
  transaction<T>(fn: (storage: RegistryTransaction) => Promise<T>): Promise<T>;
}
export interface RegistryScope {
  db: MetaDb | undefined;
  storage: RegistryStorage;
  /** 评分盖章的种子（`STANDING_SEED`）。 */
  seed?: string;
}
export interface RegistryRuntime {
  exclusive<T>(fn: (scope: RegistryScope) => Promise<T>, durableSteps?: boolean): Promise<T>;
}
