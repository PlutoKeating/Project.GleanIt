import { serve } from '@hono/node-server';
import type { AddressInfo } from 'node:net';
import { isAbsolute } from 'node:path';
import { makeApp } from '../app';
import { csv, type Env } from '../config';
import { completeDeletion } from '../db';
import { trustUrl } from '../causally';
import { openNodePlatform } from './platform';
import { controlOrigin } from '../onboarding';

export interface NodeConfig {
  home: string;
  env: Omit<Env, 'DB' | 'DEVICE_REGISTRY' | 'PAGES_ORIGIN'>;
  hostname: string;
  port: number;
}

/** No default issuer, credentials, home or development authentication exceptions. */
export function nodeConfig(values: Record<string, string | undefined>): NodeConfig {
  const required = (name: string) => {
    const value = values[name]?.trim();
    if (!value) throw new Error(`${name} must be explicitly configured`);
    return value;
  };
  const home = required('GLEANIT_HOME');
  if (!isAbsolute(home)) throw new Error('GLEANIT_HOME must be absolute');
  const issuer = required('CAUSALLY_ISSUER');
  const origin = controlOrigin(required('CONTROL_ORIGIN'));
  const appEnv = values.APP_ENV ?? 'production';
  const hostname = values.LISTEN_HOST ?? '127.0.0.1';
  if (!['production', 'development'].includes(appEnv)) throw new Error('APP_ENV must be production or development');
  if (appEnv === 'development' && !['127.0.0.1', '::1'].includes(hostname)) throw new Error('development listener requires numeric loopback');
  const url = trustUrl(issuer, appEnv);
  if (url.search) throw new Error('invalid CAUSALLY_ISSUER');
  const optionalJwks = (name: string) => {
    const value = values[name]?.trim() || undefined;
    if (value) {
      trustUrl(value, appEnv);
    }
    return value;
  };
  const clientIds = required('CAUSALLY_CLIENT_IDS');
  const hosts = required('ALLOWED_HOSTS');
  const origins = required('CORS_ORIGINS');
  if (!csv(clientIds).length || !csv(hosts).length || !csv(origins).length) throw new Error('empty identity/host/origin configuration');
  const port = Number(values.PORT ?? '8787');
  if (!Number.isInteger(port) || port < 0 || port > 65535) throw new Error('invalid PORT');
  return { home, hostname, port, env: {
    APP_ENV: appEnv, APP_VERSION: values.APP_VERSION, DEVICE_METADATA_ENABLED: '1',
    CONTROL_ORIGIN: origin,
    CAUSALLY_ISSUER: issuer, CAUSALLY_CLIENT_IDS: clientIds, ALLOWED_HOSTS: hosts, CORS_ORIGINS: origins,
    CAUSALLY_JWKS_URL: optionalJwks('CAUSALLY_JWKS_URL'), CAUSALLY_EVENT_JWKS_URL: optionalJwks('CAUSALLY_EVENT_JWKS_URL'),
    STUN_SERVERS: values.STUN_SERVERS, STANDING_SEED: values.STANDING_SEED,
  } };
}

export async function createNodeService(config: NodeConfig) {
  const platform = await openNodePlatform(config.home, config.env.STANDING_SEED);
  try {
    const pending = await platform.db.prepare("SELECT sub_hash FROM deletion_receipts WHERE state='pending' ORDER BY sub_hash LIMIT 64").all<{ sub_hash: string }>();
    for (const { sub_hash } of pending.results) {
      try { await completeDeletion(sub_hash, platform.registry); }
      catch { console.error('pending metadata deletion incomplete; receipt retained'); }
    }
    const env: Env = { ...config.env, DB: platform.db, DEVICE_REGISTRY: platform.registry };
    const app = makeApp(env);
    const server = serve({ fetch: request => app.fetch(request, env), hostname: config.hostname, port: config.port });
    await new Promise<void>((resolve, reject) => {
      server.once('listening', resolve);
      server.once('error', reject);
    });
    const address = server.address() as AddressInfo;
    let closing: Promise<void> | undefined;
    return {
      platform,
      origin: `http://${address.family === 'IPv6' ? `[${address.address}]` : address.address}:${address.port}`,
      close(): Promise<void> {
        closing ??= (async () => {
          await new Promise<void>((resolve, reject) => server.close(error => error ? reject(error) : resolve()));
          await platform.close(); // Stop accepting requests, finish accepted work, then commit/close SQLite.
        })();
        return closing;
      },
    };
  } catch (error) {
    await platform.close();
    throw error;
  }
}
