import type { RegistryScope } from './platform';

export const DELETE_INTENT = 'delete-intent';
interface Intent { owner: string; at: number }
/** This transaction is the deletion linearization point, before any D1 operation. */
export async function beginDeletion(scope: RegistryScope, owner: string, at: number) {
  const { storage } = scope;
  await storage.transaction(async tx => {
    if (!await tx.get(DELETE_INTENT)) await tx.put(DELETE_INTENT, { owner, at } satisfies Intent);
    await tx.setAlarm(Date.now() + 1000);
  });
  await resumeDeletion(scope);
}
export async function resumeDeletion({ db, storage }: RegistryScope): Promise<boolean> {
  const intent = await storage.get<Intent>(DELETE_INTENT);
  if (!intent) return false;
  try {
    if (!db) throw new Error('deletion database unavailable');
    const { owner, at } = intent;
    await db.batch([
      db.prepare('DELETE FROM devices WHERE sub_hash=?').bind(owner),
      db.prepare('DELETE FROM revoked_device_keys WHERE sub_hash=?').bind(owner),
      db.prepare('DELETE FROM registry_anchors WHERE sub_hash=?').bind(owner),
      db.prepare('INSERT OR IGNORE INTO deleted_subs (sub_hash,deleted_at) VALUES (?,?)').bind(owner, at),
      db.prepare(`INSERT INTO deletion_receipts (sub_hash,deleted_at,kind,state,version) VALUES (?,?,'account_purged','pending',1)
        ON CONFLICT(sub_hash) DO UPDATE SET kind='account_purged',state='pending',version=MAX(deletion_receipts.version,excluded.version),deleted_at=MIN(deletion_receipts.deleted_at,excluded.deleted_at)`).bind(owner, at),
      db.prepare("UPDATE accounts SET status='deleted' WHERE sub_hash=?").bind(owner),
    ]);
    // Never deleteAll: intent and alarm must survive purge, eviction and lost replies.
    for (;;) {
      const keys = [...(await storage.list({ limit: 129 })).keys()].filter(key => key !== DELETE_INTENT);
      if (!keys.length) break;
      await storage.delete(keys);
    }
    await db.prepare("UPDATE deletion_receipts SET state='complete' WHERE sub_hash=?").bind(owner).run();
    await storage.transaction(async tx => { await tx.delete(DELETE_INTENT); await tx.deleteAlarm(); });
    return true;
  } catch (error) {
    // workerd consumes the firing alarm. Keep a durable next attempt beyond its
    // finite automatic retry budget; Node resumes this same intent after restart.
    if (await storage.get(DELETE_INTENT)) await storage.setAlarm(Date.now() + 1000);
    throw error;
  }
}
