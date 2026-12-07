import { expect, it } from 'vitest';
import { checkSignature, zero } from '../src/roster';
import { authorizationProjection, candidateProjection, digest, encode, intentProjection, receiptProjection, type Actor, type Authorization, type Candidate, type Intent, type Receipt } from '../src/groups/contract';

// RFC8032 public test key. No real account/key material; vectors frozen independently of production projections.
const key = 'd75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a';
const authority = 'aa'.repeat(32), owner = 'bb'.repeat(32), root = 'cc'.repeat(32);
const room = '11111111-1111-1111-1111-111111111111', operation_id = '22222222-2222-2222-2222-222222222222';
const agent = '33333333-3333-3333-3333-333333333333', device = '44444444-4444-4444-4444-444444444444';
const actor: Actor = { authority, owner, root, agent, device, key, roster_tip: 'ee'.repeat(32) };
it('freezes the synthetic candidate, hash-chain and service receipt signature vector', () => {
  const p: Candidate = { room, operation_id, author_agent: agent, author_device: device, observed_log_head: { seq: 0, head: zero }, claimed_base_epoch: 7, original_digest: 'dd'.repeat(32), authorization_ref: { version: 3, intent_id: null }, signature: '6143138b5bc453c010f42fd9431fea4428a0e2ceb17767df8d9f7d335a6bb6c71f6b18f296bef50100b78fb5d644f099d55ab9761f2f018ca0b1ffb388b95306' };
  expect(checkSignature(p.signature, encode(candidateProjection(actor, p)), key)).toBe(true);
  const D = digest([candidateProjection(actor, p), p.signature]);
  expect(D).toBe('e6d094c98d643e825f8b6c97433029290ade8f45a2a0247380e6b2b7a3fa406a');
  const head = digest(['gleanit/group-log/v1', authority, room, 1, zero, D]);
  expect(head).toBe('3cc64f7cdcac4a0ad5d0486ee93dce4fad40a8bdc6aca77a25b961dfd4ea3e66');
  const r: Receipt = { authority, room, candidate: p, candidate_digest: D, seq: 1, previous_head: zero, head, signature: '62edae5824b0f491b485edbd67db491179a3a58f2b3422bb47ef48b951563d492e13f092a73165cc721b9524a169f0114ea7dfe6935afc985a700ae88d41870c' };
  expect(checkSignature(r.signature, encode(receiptProjection(r)), key)).toBe(true);
  for (const changed of [{ ...r, room: operation_id }, { ...r, authority: zero }, { ...r, candidate_digest: zero }, { ...r, previous_head: root }, { ...r, seq: 2 }]) expect(checkSignature(r.signature, encode(receiptProjection(changed)), key)).toBe(false);
});
it('freezes the synthetic management and signed authorization projection vector', () => {
  const p: Intent = { room, operation_id, author_agent: agent, author_device: device, authorization_ref: 0, action: 'create', keypackage_digest: 'dd'.repeat(32), signature: 'f9bdc2c4d0a75fe3ab380ca2bf6383ad3210df2a9a81db2ee71216e7cf495131ac5cc1722062854a54faf422f526ac3421484e9bf051213bb773c1d45fb49801' };
  expect(checkSignature(p.signature, encode(intentProjection(actor, p)), key)).toBe(true);
  const r: Authorization = { authority, room, version: 1, at_seq: 0, intent: p, actor: { owner, root, key, roster_tip: actor.roster_tip }, signature: '90ed7b0feda23f65264a80dc4ba66879f1ff5e5acf127acb4dd0c8f484eaf60f099c617caf923845aaf3f8a727a9ee9b8f2c2cc57c627189034961659324c30c' };
  expect(checkSignature(r.signature, encode(authorizationProjection(r)), key)).toBe(true);
  for (const changed of [{ ...r, at_seq: 1 }, { ...r, actor: { ...r.actor, owner: root } }, { ...r, intent: { ...p, keypackage_digest: zero } }]) expect(checkSignature(r.signature, encode(authorizationProjection(changed)), key)).toBe(false);
});
