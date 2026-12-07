import original from '../../../../spec/vectors/roster_v2.json';
import { ed25519 } from '@noble/curves/ed25519';
import { blake3 } from '@noble/hashes/blake3';
import { sha256 } from '@noble/hashes/sha2';
import { bytesToHex, hexToBytes, utf8ToBytes } from '@noble/hashes/utils';

export const seed = (label: string) => sha256(utf8ToBytes('gleanit roster v2 synthetic test only: ' + label.replace(/^device(\d+)$/, 'ed25519/$1')));
export const sign = (message: string, label: string) => bytesToHex(ed25519.sign(utf8ToBytes(message), seed(label)));
export const ownerOf = (sub: string) => bytesToHex(sha256(utf8ToBytes(sub)));
export function signed(entry: typeof original.entries[number], owner: string) {
  const signature = sign(['gleanit/roster/v2', owner, entry.change.agent_id, entry.height, entry.parent, bytesToHex(Uint8Array.from(entry.change.root_signature)), entry.writer_device_id, entry.epoch_key_commitment].join(':'), 'root');
  return { ...entry, signature, writer_signature: sign(JSON.stringify(['gleanit/roster-writer/v1', owner, entry.change.agent_id, entry.height, entry.parent, signature]), 'device' + parseInt(entry.writer_device_id.slice(0, 2), 16)) };
}
export const tipOf = (entry: { signature: string }) => bytesToHex(sha256(hexToBytes(entry.signature)));
const entries: typeof original.entries = [];
for (const entry of original.entries.slice(0, 3)) entries.push(signed({ ...entry, parent: entries.length ? tipOf(entries.at(-1)!) : '0'.repeat(64) }, ownerOf('fixture-user')));
export const vector = { ...original, entries, sub_hash: ownerOf('fixture-user'), tip: tipOf(entries.at(-1)!) };
export function enrollment(sub: string, authority: string, agent = original.agent_id) {
  const owner = ownerOf(sub);
  const device = { device_id: original.entries[0]!.change.device_id, ed25519_pubkey: [...ed25519.getPublicKey(seed('device1'))], xwing_pubkey: Array(1216).fill(7) as number[] };
  const old = original.entries[0]!;
  const canonical = { agent_id: agent, device_id: device.device_id, ed25519_pubkey: bytesToHex(Uint8Array.from(device.ed25519_pubkey)), epoch: 1, op: 'add_device', xwing_pubkey_blake3: bytesToHex(blake3(Uint8Array.from(device.xwing_pubkey))) };
  const change = { ...canonical, ed25519_pubkey: device.ed25519_pubkey, root_signature: [...ed25519.sign(blake3(utf8ToBytes(JSON.stringify(canonical)), { context: 'quetzalcoatl/v2/root-membership-v1' }), seed('root'))] };
  const genesis = signed({ ...old, change }, owner);
  const projection = [device.device_id, bytesToHex(Uint8Array.from(device.ed25519_pubkey)), bytesToHex(Uint8Array.from(device.xwing_pubkey))];
  return { agent_id: agent, root_key_hex: original.root, device, genesis, signature: sign(JSON.stringify(['gleanit/enroll/v1', authority, owner, agent, original.root, genesis.signature, projection]), 'device1') };
}
