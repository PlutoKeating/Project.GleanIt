import vector from '../../../../spec/vectors/roster_v2.json';
import { Registry } from '../../src/registry';
import type { RegistryScope } from '../../src/platform';
import type { Member } from '../../src/roster';
import { seed, signed } from './roster';
import { ed25519 } from '@noble/curves/ed25519';
import { blake3 } from '@noble/hashes/blake3';
import { bytesToHex, utf8ToBytes } from '@noble/hashes/utils';

export async function rosterContract(scope: RegistryScope) {
  const { sub_hash: owner, agent_id: agent, root } = vector;
  const registry = new Registry({ exclusive: fn => fn(scope) });
  await scope.db!.prepare('INSERT INTO registry_anchors VALUES (?,?,?)').bind(owner, agent, root).run();
  const post = async (body: unknown, status: number) => {
    const result = await registry.fetch(new Request(`https://registry/${owner}/${agent}/roster`, { method: 'POST', body: JSON.stringify(body) }));
    if (result.status !== status) throw new Error(`expected ${status}, got ${result.status}: ${await result.text()}`);
  };
  type Entry = typeof vector.entries[number];
  const resign = (entry: Entry) => {
    const c = entry.change;
    const canonical = { agent_id: c.agent_id, device_id: c.device_id, ed25519_pubkey: bytesToHex(Uint8Array.from(c.ed25519_pubkey)), epoch: c.epoch, op: c.op, xwing_pubkey_blake3: c.xwing_pubkey_blake3 };
    return signed({ ...entry, change: { ...c, root_signature: [...ed25519.sign(blake3(utf8ToBytes(JSON.stringify(canonical)), { context: 'quetzalcoatl/v2/root-membership-v1' }), seed('root'))] } }, owner);
  };
  for (const [i, entry] of vector.entries.entries()) {
    if (i === 0) {
      const { writer_device_id, writer_signature, epoch_key_commitment, ...v1 } = entry;
      await post(v1, 400);
      await post({ ...entry, height: Number.MAX_SAFE_INTEGER + 1 }, 400);
      await post({ ...entry, secret: 'forbidden' }, 400);
      await post({ ...entry, change: { ...entry.change, secret: 'forbidden' } }, 400);
    }
    if (i === 1) {
      await post(signed({ ...entry, writer_device_id: entry.change.device_id }, owner), 403);
      await post(signed({ ...entry, epoch_key_commitment: 'ab'.repeat(32) }, owner), 409);
    }
    if (i === 2) {
      await post(signed({ ...entry, writer_device_id: entry.change.device_id }, owner), 409); // Two devices: self-revoke still forbidden.
      await post(resign({ ...entry, change: { ...entry.change, epoch: 3 } }), 409);
      await post(signed({ ...entry, epoch_key_commitment: vector.entries[0]!.epoch_key_commitment }, owner), 409);
    }
    if (i === 3) {
      await post(signed({ ...entry, writer_device_id: vector.entries[0]!.writer_device_id }, owner), 403); // Revoked root holder.
      await post(resign({ ...entry, epoch_key_commitment: 'ad'.repeat(32), change: { ...vector.entries[1]!.change, epoch: 3, op: 'revoke_device' } }), 409); // Last device cannot revoke itself.
    }
    await post({ ...entry, writer_signature: '00'.repeat(64) }, 403);
    await post(entry, 200);
    const expected = vector.expected_prefixes[i]!;
    const head = await scope.storage.get<{ height: number; tip: string; epoch: number }>(agent + ':head');
    if (head?.height !== expected.checkpoint.height || head.tip !== expected.checkpoint.tip || head.epoch !== expected.epoch) throw new Error('golden checkpoint mismatch');
    const members = [...await scope.storage.list<Member>({ prefix: agent + ':member:' })].filter(([, m]) => m.active).map(([key]) => key.slice((agent + ':member:').length)).sort();
    if (JSON.stringify(members) !== JSON.stringify(expected.active_device_ids)) throw new Error('golden active set mismatch');
    for (const [epoch, commitment] of Object.entries(expected.epoch_key_commitments)) if (await scope.storage.get(agent + ':epoch:' + epoch) !== commitment) throw new Error('golden epoch history mismatch');
  }
  const old = vector.entries[0]!, last = vector.entries.at(-1)!;
  const base = { ...last, height: 5, parent: vector.expected_prefixes.at(-1)!.checkpoint.tip };
  await post(resign({ ...base, change: { ...old.change, epoch: 2 } }), 409); // Reused revoked ID/key.
  await post(resign({ ...base, change: { ...old.change, device_id: '04040404-0404-0404-0404-040404040404', epoch: 2 } }), 409); // Reused key under a new ID.
  await post(resign({ ...base, change: { ...last.change, device_id: old.change.device_id } }), 409); // Old ID with another key.
  await post(resign({ ...base, epoch_key_commitment: old.epoch_key_commitment, change: { ...last.change, op: 'revoke_device', epoch: 3 } }), 409); // Historic commitment reuse.
  return { prefixes: vector.entries.length, protocol: 2 };
}
