// Synthetic HTTPS issuer and TLS proxy to the built production Node adapter.
import https from 'node:https';
import http from 'node:http';
import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import { createHash } from 'node:crypto';
import { spawn } from 'node:child_process';
import { createSocket } from 'node:dgram';
import { pathToFileURL } from 'node:url';
const [service, home] = process.argv.slice(2);
const { generateKeyPair, exportJWK, SignJWT } = await import(pathToFileURL(service + '/node_modules/jose/dist/webapi/index.js'));
const pair = await generateKeyPair('RS256');
const jwk = { ...await exportJWK(pair.publicKey), kid: 'fixture', alg: 'RS256', use: 'sig' };
const codes = new Map();
const counts = { token: 0, refresh: 0, enroll: 0, roster: 0, browser: 0, leases: 0, appendPosts: 0, errors: [] };
let origin, upstream, child;
function settings() { try { return JSON.parse(readFileSync(home + '/settings.json')); } catch { return {}; } }
function save() { writeFileSync(home + '/counts.json', JSON.stringify(counts)); }
function json(res, value, status = 200) { res.writeHead(status, { 'Content-Type': 'application/json' }); res.end(JSON.stringify(value)); }
async function token(sub = 'fixture-account-only') { return new SignJWT({ sub, serial: counts.token + counts.refresh, client_id: 'gleanit-runtime', scp: ['openid', 'gleanit.devices.read', 'gleanit.devices.write'] }).setProtectedHeader({ alg: 'RS256', kid: 'fixture' }).setIssuer(origin).setIssuedAt().setExpirationTime('1h').sign(pair.privateKey); }
const server = https.createServer({ key: readFileSync(home + '/key.pem'), cert: readFileSync(home + '/cert.pem') }, async (req, res) => {
  const config = settings();
  const url = new URL(req.url, origin);
  if (url.pathname === '/.well-known/openid-configuration') return json(res, { issuer: config.wrongIssuer ? origin + '/wrong' : origin, authorization_endpoint: origin + '/authorize', token_endpoint: origin + '/token', userinfo_endpoint: origin + '/userinfo', jwks_uri: origin + '/jwks', response_types_supported: ['code'], code_challenge_methods_supported: ['S256'] });
  if (url.pathname === '/jwks') return json(res, { keys: [jwk] });
  if (url.pathname === '/authorize') {
    const redirect = url.searchParams.get('redirect_uri');
    let callback;
    try { callback = new URL(redirect); } catch { return json(res, { error: 'invalid_redirect_uri' }, 400); }
    const registeredPath = '/oauth/callback/' + createHash('sha256').update(origin).digest('hex');
    if (callback.protocol !== 'http:' || callback.hostname !== '127.0.0.1' || callback.pathname !== registeredPath || callback.search || callback.hash || callback.username || callback.password || Number(callback.port) < 1 || callback.href !== redirect) return json(res, { error: 'invalid_redirect_uri' }, 400);
    if (url.searchParams.get('client_id') !== 'gleanit-runtime' || url.searchParams.get('response_type') !== 'code' || url.searchParams.get('code_challenge_method') !== 'S256' || !/^[A-Za-z0-9_-]{43}$/.test(url.searchParams.get('code_challenge') ?? '') || !url.searchParams.get('state')) return json(res, { error: 'invalid_request' }, 400);
    counts.browser++; save();
    const code = 'CANARY-authorization-code-' + counts.browser;
    codes.set(code, { challenge: url.searchParams.get('code_challenge'), redirect, client: url.searchParams.get('client_id'), sub: url.searchParams.get('login_hint') || 'fixture-account-only' });
    callback.searchParams.set('code', code);
    callback.searchParams.set('state', config.wrongState ? 'CANARY-wrong-state' : url.searchParams.get('state'));
    res.writeHead(302, { Location: callback.href }); return res.end();
  }
  if (url.pathname === '/token') {
    let body = ''; for await (const chunk of req) body += chunk;
    const form = new URLSearchParams(body);
    let grantedSub = 'fixture-account-only';
    if (form.get('grant_type') === 'authorization_code') {
      counts.token++; save();
      const expected = codes.get(form.get('code')); codes.delete(form.get('code'));
      if (!expected || form.get('client_id') !== expected.client || form.get('redirect_uri') !== expected.redirect || createHash('sha256').update(form.get('code_verifier') ?? '').digest('base64url') !== expected.challenge) return json(res, { error: 'invalid_grant' }, 400);
      grantedSub = expected.sub;
    } else { counts.refresh++; save(); if (form.get('refresh_token') !== 'CANARY-refresh-token') return json(res, { error: 'invalid_grant' }, 400); }
    return json(res, { access_token: await token(grantedSub), refresh_token: 'CANARY-refresh-token', token_type: 'Bearer', expires_in: 3600, scope: 'openid gleanit.devices.read gleanit.devices.write offline_access' });
  }
  if (url.pathname === '/userinfo') {
    const auth = req.headers.authorization ?? '', payload = auth.split('.')[1];
    let sub = 'fixture-account-only';
    if (payload) { try { sub = JSON.parse(Buffer.from(payload, 'base64url')).sub; } catch {} }
    return json(res, { sub });
  }
  if (!upstream) return json(res, {}, 503);
  if (config.rejectFirstToken && req.headers.authorization?.startsWith('Bearer ') && JSON.parse(Buffer.from(req.headers.authorization.split('.')[1], 'base64url')).serial === 1) return json(res, {}, 401);
  if (config.forbidden) return json(res, {}, 403);
  let heldBody;
  if (req.method === 'POST' && url.pathname.endsWith('/lease') && config.holdLeaseDevice) {
    const chunks = []; for await (const chunk of req) chunks.push(chunk);
    heldBody = Buffer.concat(chunks);
    if (JSON.parse(heldBody).device_id === config.holdLeaseDevice) {
      writeFileSync(home + '/lease-held', 'held');
      while (!existsSync(home + '/release-lease') && !res.destroyed) await new Promise(resolve => setTimeout(resolve, 10));
      if (res.destroyed) return;
    }
  }
  if (req.method === 'POST' && url.pathname.endsWith('/roster')) { counts.appendPosts++; save(); }
  if (req.method === 'POST' && url.pathname.endsWith('/lease')) { counts.leases++; save(); }
  if (config.holdDefault && url.pathname === '/api/agents/default' && req.method === 'GET') {
    res.once('close', () => {
      if (!res.writableEnded) writeFileSync(home + '/default-response-closed', 'closed');
    });
    writeFileSync(home + '/default-held', 'held');
    while (!existsSync(home + '/release-default') && !res.destroyed) await new Promise(resolve => setTimeout(resolve, 10));
    if (res.destroyed) return;
  }
  if (url.pathname === '/api/agents/default' && req.method === 'POST') {
    counts.enroll++; save();
    if (config.dropBeforeEnroll) { res.destroy(); return; }
  }
  if (url.pathname.endsWith('/roster')) {
    counts.roster++; save();
    if (config.emptyRoster) return json(res, { height: 1, tip: '0'.repeat(64), witness_epoch: 0, freshness: 'global_latest_unknown', entries: [] });
    if (config.signedRoster) return json(res, JSON.parse(readFileSync(home + '/signed-roster.json')));
  }
  if (config.slow && url.pathname === '/api/agents/default') await new Promise(resolve => setTimeout(resolve, 2500));
  if (config.rejectOnce && url.pathname === '/api/agents/default') {
    writeFileSync(home + '/settings.json', JSON.stringify({ ...config, rejectOnce: false }));
    return json(res, {}, 401);
  }
  const remote = http.request(upstream + req.url, { method: req.method, headers: req.headers }, async upstreamResponse => {
    if (upstreamResponse.statusCode >= 400) {
      counts.errors.push({ path: url.pathname, status: upstreamResponse.statusCode });
      counts.errors = counts.errors.slice(-24); save();
    }
    if (config.holdEnrollResponse && url.pathname === '/api/agents/default' && req.method === 'POST') {
      const chunks = []; for await (const chunk of upstreamResponse) chunks.push(chunk);
      writeFileSync(home + '/enroll-committed', String(upstreamResponse.statusCode));
      while (!existsSync(home + '/release-enroll') && !res.destroyed) await new Promise(resolve => setTimeout(resolve, 10));
      if (res.destroyed) return;
      res.writeHead(upstreamResponse.statusCode, upstreamResponse.headers); res.end(Buffer.concat(chunks)); return;
    }
    if (config.loseEnroll && url.pathname === '/api/agents/default' && req.method === 'POST') {
      upstreamResponse.resume(); upstreamResponse.on('end', () => res.destroy()); return;
    }
    res.writeHead(upstreamResponse.statusCode, upstreamResponse.headers); upstreamResponse.pipe(res);
  });
  remote.on('error', () => res.destroy());
  if (heldBody) remote.end(heldBody); else req.pipe(remote);
});
await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
origin = `https://127.0.0.1:${server.address().port}`;
// An owned, non-answering UDP endpoint stands in for the STUN list: the daemon
// under test never probes a real public server, and its probes are observable.
const stun = createSocket('udp4');
const stunSources = new Set();
stun.on('message', (_bytes, remote) => {
  stunSources.add(`${remote.address}:${remote.port}`);
  writeFileSync(home + '/stun-sources.json', JSON.stringify([...stunSources]));
});
await new Promise(resolve => stun.bind(0, '127.0.0.1', resolve));
save();
child = spawn(process.execPath, [service + '/dist/node/main.mjs'], { env: {
  PATH: process.env.PATH, APP_ENV: 'production', GLEANIT_HOME: home + '/metadata',
  STUN_SERVERS: `127.0.0.1:${stun.address().port}`,
  CONTROL_ORIGIN: origin, CAUSALLY_ISSUER: origin, CAUSALLY_CLIENT_IDS: 'gleanit-runtime',
  ALLOWED_HOSTS: new URL(origin).hostname, CORS_ORIGINS: origin, PORT: '0', LISTEN_HOST: '127.0.0.1', NODE_EXTRA_CA_CERTS: home + '/ca.pem',
}, stdio: ['ignore', 'pipe', 'inherit'] });
child.stdout.on('data', bytes => {
  const found = /gleanit-api listening (http:\/\/[^\s]+)/.exec(String(bytes));
  if (found) { upstream = found[1]; console.log(origin); }
});
child.on('exit', code => { if (code) process.exit(code); });
let closing = false;
function close() { if (closing) return; closing = true; child.kill('SIGTERM'); server.close(); stun.close(); }
process.on('SIGTERM', close);
process.stdin.resume();
process.stdin.on('end', close);
