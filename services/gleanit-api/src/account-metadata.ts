import { Hono, type Context } from 'hono';
import type { AppEnv } from './app';
import type { MetaDb } from './platform';
import { subHash } from './causally';
import { createDevice, getDevices, removeDevice, revoke } from './devices';
import { me } from './me';
import { readCappedBody } from './http';

/** Carry verified identity into the account gate, never caller-selected dispatch headers. */
export async function accountMetadataRoute(c: Context<AppEnv>) {
  if (!c.env.DEVICE_REGISTRY) return c.json({ detail: 'registry unavailable' }, 503);
  const sub = c.get('auth').sub, owner = await subHash(sub);
  const body = c.req.method === 'POST' ? await readCappedBody(c.req.raw, 16384) : undefined;
  if (body === null) return c.json({ detail: 'request too large' }, 413);
  return c.env.DEVICE_REGISTRY.fetch(owner, new Request(`https://registry/${owner}/metadata${new URL(c.req.url).pathname}`, {
    method: c.req.method, body, headers: { 'X-Verified-Subject': encodeURIComponent(sub) },
  }));
}
export async function accountMetadata(req: Request, owner: string, db: MetaDb) {
  const sub = decodeURIComponent(req.headers.get('X-Verified-Subject') ?? '');
  if (!sub || await subHash(sub) !== owner) return Response.json({ detail: 'invalid account' }, { status: 403 });
  const app = new Hono<AppEnv>();
  app.use('*', async (c, next) => { c.set('auth', { sub, payload: {} }); await next(); });
  app.get('/api/me', me);
  app.get('/api/devices', getDevices);
  app.post('/api/devices', createDevice);
  app.delete('/api/devices/:id', removeDevice);
  app.post('/api/devices/:id/revoke', revoke);
  const url = new URL(req.url);
  url.pathname = url.pathname.slice(`/${owner}/metadata`.length);
  return app.fetch(new Request(url, req), { DB: db });
}
