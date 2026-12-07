import { request } from 'node:http';

// Node's fetch ignores a supplied Host. Use real HTTP for production Host-boundary tests.
export function httpFetch(url: string, init: RequestInit = {}): Promise<Response> {
  return new Promise((resolve, reject) => {
    const req = request(url, { method: init.method, headers: Object.fromEntries(new Headers(init.headers).entries()) }, res => {
      const chunks: Uint8Array[] = [];
      res.on('data', (chunk: Uint8Array) => chunks.push(chunk));
      res.on('error', reject);
      res.on('end', () => {
        const headers = new Headers();
        for (const [key, value] of Object.entries(res.headers)) if (value !== undefined) headers.set(key, Array.isArray(value) ? value.join(', ') : value);
        resolve(new Response(res.statusCode === 204 ? null : Buffer.concat(chunks), { status: res.statusCode, headers }));
      });
    });
    req.on('error', reject);
    if (init.body !== undefined && typeof init.body !== 'string') throw new TypeError('fixture only sends string bodies');
    req.end(init.body);
  });
}
