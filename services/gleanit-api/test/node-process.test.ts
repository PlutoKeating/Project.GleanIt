import { spawn, execFile } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { DatabaseSync } from 'node:sqlite';
import { fileURLToPath, URL } from 'node:url';
import { promisify } from 'node:util';
import { afterAll, beforeAll, expect, it } from 'vitest';
import { startFakeIssuer, type FakeIssuer } from './helpers/causally';
import { httpFetch } from './helpers/http';

const root = fileURLToPath(new URL('../', import.meta.url));
const home = mkdtempSync('/tmp/opencode/gleanit-process-');
let issuer: FakeIssuer;
const children: ReturnType<typeof launch>[] = [];
function launch() {
  const child = spawn(process.execPath, ['dist/node/main.mjs'], { cwd: root, env: {
    PATH: process.env.PATH, APP_ENV: 'development', GLEANIT_HOME: home, CAUSALLY_ISSUER: issuer.issuer,
    CONTROL_ORIGIN: 'https://metadata.example',
    CAUSALLY_CLIENT_IDS: 'gleanit-runtime', ALLOWED_HOSTS: 'metadata.example', CORS_ORIGINS: 'https://governance.example', PORT: '0', LISTEN_HOST: '127.0.0.1',
  }, stdio: ['ignore', 'pipe', 'pipe'] });
  let output = '';
  let errors = '';
  child.stderr.on('data', chunk => { errors += String(chunk); });
  const exited = new Promise<number | null>(resolve => child.once('exit', resolve));
  const ready = new Promise<string>((resolve, reject) => {
    const timeout = setTimeout(() => reject(new Error('Node startup timed out: ' + errors)), 10000);
    child.stdout.on('data', chunk => {
      output += String(chunk);
      const origin = /gleanit-api listening (http:\/\/[^\s]+)/.exec(output)?.[1];
      if (origin) { clearTimeout(timeout); resolve(origin); }
    });
    child.once('exit', () => { clearTimeout(timeout); reject(new Error('Node exited before listen: ' + errors)); });
  });
  // A deliberately rejected second process need not produce an unhandled ready rejection.
  void ready.catch(() => {});
  return { child, ready, exited, errors: () => errors };
}
beforeAll(async () => {
  issuer = await startFakeIssuer();
  await promisify(execFile)('npm', ['run', 'build:node'], { cwd: root });
}, 30_000);
afterAll(async () => {
  for (const p of children) if (p.child.exitCode === null && p.child.signalCode === null) p.child.kill('SIGKILL');
  await Promise.all(children.map(p => p.exited));
  await issuer?.close();
  rmSync(home, { recursive: true, force: true });
});

it('built entry rejects a second process, drains on SIGTERM, persists, and releases crash locks', async () => {
  const first = launch(); children.push(first);
  const origin = await first.ready;
  const second = launch(); children.push(second);
  expect(await second.exited).not.toBe(0);
  expect(second.errors()).toMatch(/locked|busy/i);
  const token = await issuer.signAccess('process-fixture');
  expect((await httpFetch(origin + '/api/me', { headers: { Host: 'metadata.example', Authorization: `Bearer ${token}` } })).status).toBe(200);
  first.child.kill('SIGTERM');
  expect(await first.exited).toBe(0);
  const db = new DatabaseSync(home + '/metadata.sqlite', { readOnly: true });
  try { expect(db.prepare('SELECT count(*) AS n FROM accounts').get()?.n).toBe(1); }
  finally { db.close(); }
  const restarted = launch(); children.push(restarted);
  const nextOrigin = await restarted.ready;
  expect((await httpFetch(nextOrigin + '/health', { headers: { Host: 'metadata.example' } })).status).toBe(200);
  restarted.child.kill('SIGKILL');
  await restarted.exited;
  const afterCrash = launch(); children.push(afterCrash);
  await afterCrash.ready;
  afterCrash.child.kill('SIGTERM');
  expect(await afterCrash.exited).toBe(0);
}, 30_000);
