// Real production image acceptance. Only synthetic data and uniquely named Docker resources.
import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { randomUUID, createHash } from 'node:crypto';
import { chmodSync, mkdtempSync, readdirSync, readFileSync, rmSync } from 'node:fs';
import { createServer } from 'node:https';
import { request } from 'node:http';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { promisify } from 'node:util';
import { setTimeout as delay } from 'node:timers/promises';
import { exportJWK, generateKeyPair, SignJWT } from 'jose';
import { build } from 'esbuild';

const exec = promisify(execFile);
const root = fileURLToPath(new URL('../', import.meta.url));
const id = `gleanit-meta-qa-${randomUUID()}`;
const image = `${id}:test`, volume = `${id}-data`;
const directory = mkdtempSync('/tmp/opencode/gleanit-container-');
const certificate = `${directory}/synthetic-ca.pem`;
const containers = new Set();
let imageBuilt = false, volumeCreated = false, issuerServer;
const docker = async (...args) => (await exec('docker', args, { cwd: root, maxBuffer: 16 * 1024 * 1024 })).stdout.trim();
const check = message => console.log(`PASS ${message}`);

function http(url, { method = 'GET', headers = {}, body } = {}) {
  return new Promise((resolve, reject) => {
    const req = request(url, { method, headers: { Host: 'metadata.example', ...headers } }, res => {
      const chunks = [];
      res.on('data', chunk => chunks.push(chunk));
      res.on('end', () => resolve({ status: res.statusCode, body: Buffer.concat(chunks).toString(), headers: res.headers }));
      res.on('error', reject);
    });
    req.on('error', reject);
    req.end(body);
  });
}

async function originOf(name) {
  for (let attempt = 0; attempt < 100; attempt++) {
    const logs = await docker('logs', name);
    const origin = /gleanit-api listening (http:\/\/[^\s]+)/.exec(logs)?.[1];
    if (origin) return origin;
    const running = await docker('inspect', '--format', '{{.State.Running}}', name);
    if (running !== 'true') throw new Error(`container failed to start: ${logs}`);
    await delay(100);
  }
  throw new Error('container startup timed out');
}

try {
  await exec('openssl', ['req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-days', '1', '-subj', '/CN=GleanIt synthetic container issuer', '-addext', 'subjectAltName=IP:127.0.0.1', '-keyout', `${directory}/synthetic-key.pem`, '-out', certificate]);
  chmodSync(certificate, 0o644);
  const access = await generateKeyPair('ES256');
  const event = await generateKeyPair('ES256');
  const accessKeys = { keys: [{ ...await exportJWK(access.publicKey), kid: 'access', alg: 'ES256' }] };
  const eventKeys = { keys: [{ ...await exportJWK(event.publicKey), kid: 'event', alg: 'ES256' }] };
  let issuer;
  issuerServer = createServer({ key: readFileSync(`${directory}/synthetic-key.pem`), cert: readFileSync(certificate) }, (req, res) => {
    const response = req.url === '/.well-known/openid-configuration' ? { issuer, jwks_uri: issuer + '/access-keys' }
      : req.url === '/access-keys' ? accessKeys : req.url === '/security-events/jwks.json' ? eventKeys : undefined;
    res.writeHead(response ? 200 : 404, { 'content-type': 'application/json' });
    res.end(JSON.stringify(response ?? {}));
  });
  await new Promise(resolve => issuerServer.listen(0, '127.0.0.1', resolve));
  issuer = `https://127.0.0.1:${issuerServer.address().port}`;
  console.log(`Building isolated image ${image}`);
  console.log(await docker('build', '--secret', 'id=npm,env=NODE_AUTH_TOKEN', '--file', 'Dockerfile', '--tag', image, '../..'));
  imageBuilt = true;
  await docker('volume', 'create', '--label', `gleanit.qa=${id}`, volume);
  volumeCreated = true;
  const start = async suffix => {
    const name = `${id}-${suffix}`;
    containers.add(name);
    await docker('run', '--detach', '--name', name, '--label', `gleanit.qa=${id}`, '--network', 'host',
      '--mount', `type=volume,source=${volume},target=/data`, '--mount', `type=bind,source=${certificate},target=/fixture/ca.pem,readonly`,
      '--env', 'NODE_EXTRA_CA_CERTS=/fixture/ca.pem', '--env', 'APP_ENV=production', '--env', 'LISTEN_HOST=127.0.0.1', '--env', 'PORT=0',
      '--env', `CAUSALLY_ISSUER=${issuer}`, '--env', 'CONTROL_ORIGIN=https://metadata.example', '--env', 'CAUSALLY_CLIENT_IDS=gleanit-runtime', '--env', 'ALLOWED_HOSTS=metadata.example', '--env', 'CORS_ORIGINS=https://governance.example', image);
    return { name, origin: await originOf(name) };
  };
  const inspectData = name => docker('exec', name, 'node', '--input-type=module', '-e', `
    import {statSync,readdirSync} from 'node:fs'; import {DatabaseSync} from 'node:sqlite';
    const db=new DatabaseSync('/data/metadata.sqlite',{readOnly:true});
    console.log(JSON.stringify({uid:process.getuid(),directory:statSync('/data').mode&511,file:statSync('/data/metadata.sqlite').mode&511,
      migrations:db.prepare('SELECT name,digest FROM node_migrations ORDER BY name').all(), resources:readdirSync('/app/migrations').filter(n=>n.endsWith('.sql')).sort()})); db.close();`);
  const stop = async name => {
    await docker('stop', '--signal', 'SIGTERM', '--time', '20', name);
    assert.equal(await docker('inspect', '--format', '{{.State.ExitCode}}', name), '0');
    await docker('rm', name);
    containers.delete(name);
  };
  const first = await start('first');
  const initial = JSON.parse(await inspectData(first.name));
  assert.notEqual(initial.uid, 0);
  assert.equal(initial.directory, 0o700);
  assert.equal(initial.file, 0o600);
  assert.deepEqual(initial.migrations.map(row => row.name), readdirSync(root + '/migrations').filter(name => name.endsWith('.sql')).sort());
  assert.deepEqual(initial.resources, initial.migrations.map(row => row.name));
  check('non-root runtime, private volume/files, every migration resource applied');
  assert.equal((await http(first.origin + '/health', { headers: { Host: 'attacker.example' } })).status, 403);
  assert.equal((await http(first.origin + '/api/devices')).status, 401);
  const token = await new SignJWT({ sub: 'container-synthetic-owner', client_id: 'gleanit-runtime', scp: ['gleanit.devices.read', 'gleanit.devices.write'] }).setIssuer(issuer).setAudience(['gleanit-runtime']).setProtectedHeader({ alg: 'ES256', kid: 'access' }).setIssuedAt().setExpirationTime('10m').sign(access.privateKey);
  const auth = { Authorization: `Bearer ${token}` };
  const device = { device_id: 'container-synthetic-device', platform: 'linux', public_key: 'ab'.repeat(32), display_name: 'Synthetic container fixture' };
  const stored = await http(first.origin + '/api/devices', { method: 'POST', headers: auth, body: JSON.stringify(device) });
  assert.equal(stored.status, 200, stored.body);
  check('production Host/JWT enforcement and authenticated write via real TLS issuer/JWKS');
  await build({ entryPoints: [root + '/test/helpers/roster.ts'], outfile: directory + '/synthetic-roster.mjs', bundle: true, platform: 'node', format: 'esm' });
  const { enrollment, ownerOf, sign, tipOf } = await import(pathToFileURL(directory + '/synthetic-roster.mjs').href);
  const digest = createHash('sha256').update('gleanit/control-plane/authority/v1\0');
  for (const value of ['https://metadata.example', issuer, 'gleanit-runtime']) {
    const length = Buffer.alloc(8); length.writeBigUInt64BE(BigInt(Buffer.byteLength(value))); digest.update(length).update(value);
  }
  const authority = digest.digest('hex'), sub = 'container-synthetic-owner';
  const registration = enrollment(sub, authority);
  const hiddenRegistration = JSON.stringify(registration).replace('"height":', '"height":{"private_seed":"synthetic-secret"},"\\u0068eight":');
  const rejectedRegistration = await http(first.origin + '/api/agents/default', { method: 'POST', headers: auth, body: hiddenRegistration });
  assert.equal(rejectedRegistration.status, 400, rejectedRegistration.body);
  assert.deepEqual(JSON.parse(rejectedRegistration.body), { detail: 'invalid JSON' });
  assert.deepEqual(JSON.parse((await http(first.origin + '/api/agents/default', { headers: auth })).body), { state: 'absent' });
  const enroll = await http(first.origin + '/api/agents/default', { method: 'POST', headers: auth, body: JSON.stringify(registration) });
  assert.equal(enroll.status, 200, enroll.body);
  assert.equal(JSON.parse(enroll.body).state, 'registered');
  const pairing = 'af'.repeat(32), issued_at = Date.now(), expires_at = issued_at + 600000;
  const checkpoint = { height: 1, tip: tipOf(registration.genesis) }, candidates = ['192.0.2.1:7842'];
  const D = registration.device, P = [D.device_id, Buffer.from(D.ed25519_pubkey).toString('hex'), Buffer.from(D.xwing_pubkey).toString('hex')];
  const startBody = { op: 'start', issued_at, expires_at, root_key_hex: registration.root_key_hex, checkpoint, device: D, candidates, signature: sign(JSON.stringify(['gleanit/pair-start/v1', authority, ownerOf(sub), registration.agent_id, pairing, issued_at, expires_at, registration.root_key_hex, 1, checkpoint.tip, P, candidates]), 'device1') };
  const pairingPath = `/api/agents/${registration.agent_id}/pairings/${pairing}`;
  const hiddenStart = JSON.stringify(startBody).replace('"height":', '"height":{"private_seed":"synthetic-secret"},"\\u0068eight":');
  const rejectedStart = await http(first.origin + pairingPath, { method: 'POST', headers: auth, body: hiddenStart });
  assert.equal(rejectedStart.status, 400, rejectedStart.body);
  assert.equal((await http(first.origin + pairingPath, { headers: auth })).status, 404);
  assert.equal((await docker('logs', first.name)).includes('synthetic-secret'), false);
  check('ambiguous signed JSON rejected before persistence, with no payload in logs');
  const started = await http(first.origin + pairingPath, { method: 'POST', headers: auth, body: JSON.stringify(startBody) });
  assert.equal(started.status, 200, started.body);
  check('production TLS default enrollment and signed public pairing');
  await stop(first.name);
  check('first container SIGTERM exits 0 without forced kill');
  const second = await start('rebuilt');
  assert.deepEqual(JSON.parse(await inspectData(second.name)), initial);
  const listed = await http(second.origin + '/api/devices', { headers: auth });
  assert.equal(listed.status, 200, listed.body);
  assert.equal(JSON.parse(listed.body).devices[0].device_id, device.device_id);
  assert.equal(JSON.parse(listed.body).devices.length, 1);
  check('container removal/recreation retains metadata and migration digests without rerunning');
  const retried = await http(second.origin + '/api/agents/default', { method: 'POST', headers: auth, body: JSON.stringify(registration) });
  assert.equal(retried.status, 200, retried.body);
  assert.deepEqual(JSON.parse(retried.body).checkpoint, checkpoint);
  const meeting = await http(second.origin + pairingPath, { headers: auth });
  assert.equal(meeting.status, 200, meeting.body);
  assert.deepEqual(JSON.parse(meeting.body), { start: startBody, join: null });
  check('default retry and public pairing survive container replacement');
  const deletion = await new SignJWT({ jti: 'container-synthetic-delete', events: { 'https://schemas.openid.net/secevent/risc/event-type/account-purged': { subject: { subject_type: 'iss-sub', iss: issuer, sub: 'container-synthetic-owner' } } } }).setIssuer(issuer).setAudience('gleanit-runtime').setProtectedHeader({ alg: 'ES256', typ: 'secevent+jwt', kid: 'event' }).setIssuedAt().setExpirationTime('5m').sign(event.privateKey);
  const removed = await http(second.origin + '/api/auth/events', { method: 'POST', body: deletion });
  assert.equal(removed.status, 202, removed.body);
  assert.equal(JSON.parse(removed.body).state, 'complete');
  assert.equal((await http(second.origin + '/api/devices', { headers: auth })).status, 410);
  assert.equal((await http(second.origin + '/api/agents/default', { method: 'POST', headers: auth, body: JSON.stringify(registration) })).status, 410);
  assert.equal((await http(second.origin + pairingPath, { headers: auth })).status, 410);
  await stop(second.name);
  check('production TLS deletion trust, complete receipt, tombstone, second SIGTERM');
} finally {
  const failures = [];
  for (const name of containers) {
    try { await docker('rm', '--force', name); } catch (error) { failures.push(error); }
  }
  if (volumeCreated) { try { await docker('volume', 'rm', volume); } catch (error) { failures.push(error); } }
  if (imageBuilt) { try { await docker('image', 'rm', image); } catch (error) { failures.push(error); } }
  if (issuerServer) await new Promise(resolve => issuerServer.close(resolve));
  rmSync(directory, { recursive: true, force: true });
  if (failures.length) throw new AggregateError(failures, `cleanup failed for ${id}`);
  console.log(`CLEAN ${id}: own containers, volume, image, TLS key/certificate removed; shared caches untouched`);
}
