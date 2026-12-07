import { describe, expect, it } from "vitest";
import vector from "../../../spec/vectors/roster_v2.json";
import { verifyEntry } from "../src/roster";
import { ed25519 } from '@noble/curves/ed25519';
import { bytesToHex, utf8ToBytes } from '@noble/hashes/utils';

describe("public Rust-compatible roster entries", () => {
  it("checks both root signatures and binds the account and agent", () => {
    for (const [i, entry] of vector.entries.entries()) {
      expect(verifyEntry(entry, vector.sub_hash, vector.agent_id, vector.root)).not.toBeNull();
      expect(['gleanit/roster/v2', vector.sub_hash, vector.agent_id, entry.height, entry.parent, bytesToHex(Uint8Array.from(entry.change.root_signature)), entry.writer_device_id, entry.epoch_key_commitment].join(':')).toBe(vector.root_messages[i]);
      expect(new TextDecoder().decode(verifyEntry(entry, vector.sub_hash, vector.agent_id, vector.root)!.writer_message)).toBe(vector.writer_messages[i]);
      const writer = vector.entries.find(e => e.change.device_id === entry.writer_device_id)!.change.ed25519_pubkey;
      expect(ed25519.verify(entry.writer_signature, utf8ToBytes(vector.writer_messages[i]!), Uint8Array.from(writer), { zip215: false })).toBe(true);
      for (const bad of [
        { ...entry, parent: "aa".repeat(32) },
        { ...entry, change: { ...entry.change, epoch: 99 } },
        { ...entry, change: { ...entry.change, sealed_key: "canary" } },
      ]) {
        expect(verifyEntry(bad, vector.sub_hash, vector.agent_id, vector.root)).toBeNull();
      }
      expect(verifyEntry(entry, "ab".repeat(32), vector.agent_id, vector.root)).toBeNull();
    }
    expect(verifyEntry(vector.entries.at(-1), vector.sub_hash, vector.agent_id, vector.root)?.tip).toBe(
      vector.expected_prefixes.at(-1)!.checkpoint.tip,
    );
  });
});
