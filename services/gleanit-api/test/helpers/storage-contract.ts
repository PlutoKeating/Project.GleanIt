import type { RegistryStorage } from '../../src/platform';
import { expireDiscovery } from '../../src/discovery';

/** Identical fixture operations inside real DO storage and the production Node runtime. */
export async function storageContract(storage: RegistryStorage) {
  await storage.deleteAlarm();
  await storage.deleteAll();
  await storage.put({ 'p:a': { n: 1 }, 'p:b': 2, 'p:c': 3, 'p%:x': 4, 'q:a': 5 });
  let rolledBack = false;
  try {
    await storage.transaction(async tx => {
      await tx.put('p:a', 'changed');
      await tx.delete(['p:b', 'p:c']);
      await tx.setAlarm(Date.now() + 60_000);
      throw new Error('synthetic rollback');
    });
  } catch (error) {
    if (!(error instanceof Error) || error.message !== 'synthetic rollback') throw error;
    rolledBack = true;
  }
  const value = await storage.get('p:a');
  const multi = [...await storage.get(['p:b', 'absent'])];
  const page = [...await storage.list({ prefix: 'p:', startAfter: 'p:a', end: 'p:c', limit: 1 })];
  const literalPrefix = [...await storage.list({ prefix: 'p%' })];
  const alarm = await storage.getAlarm();
  const deleted = await storage.delete(['p:b', 'p:c', 'absent']);
  const missing = await storage.delete('absent');
  await storage.deleteAll();
  // More than one alarm batch; one future key must survive and schedule the next alarm.
  const due = Date.now() - 1000;
  const future = Date.now() + 60_000;
  for (let n = 0; n < 50; n++) await storage.put({ [`presence:${n}`]: true, [`ttl:${String(due).padStart(16, '0')}:presence:${n}`]: `presence:${n}` });
  await storage.put({ future: true, [`ttl:${String(future).padStart(16, '0')}:future`]: 'future' });
  await storage.setAlarm(future);
  await expireDiscovery(storage);
  const firstBatch = (await storage.list()).size;
  await expireDiscovery(storage);
  const remaining = [...(await storage.list()).keys()];
  const nextAlarm = await storage.getAlarm();
  await storage.deleteAlarm();
  await storage.deleteAll();
  return { rolledBack, value, multi, page, literalPrefix, alarm, deleted, missing, firstBatch, remaining: remaining.map(k => k.startsWith('ttl:') ? 'ttl:future' : k), nextAlarmMatches: nextAlarm === future };
}
