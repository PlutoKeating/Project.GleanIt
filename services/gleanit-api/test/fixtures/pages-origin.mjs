const MAX_BODY_BYTES = 65_536;
const sensitive = /^(?:code|state|verifier|code_verifier|authorization|password|secret|client_secret)$/i;

async function bodyBytes(request) {
  if (!request.body) return new Uint8Array();
  const reader = request.clone().body.getReader();
  const chunks = [];
  let size = 0;
  while (true) {
    const { done, value } = await reader.read();
    if (done) break;
    size += value.byteLength;
    if (size > MAX_BODY_BYTES) { void reader.cancel().catch(() => undefined); return null; }
    chunks.push(value);
  }
  const bytes = new Uint8Array(size);
  let offset = 0;
  for (const chunk of chunks) { bytes.set(chunk, offset); offset += chunk.byteLength; }
  return bytes;
}

function jsonHasSensitiveKey(value) {
  if (Array.isArray(value)) return value.some(jsonHasSensitiveKey);
  if (!value || typeof value !== 'object') return false;
  return Object.entries(value).some(([key, child]) => sensitive.test(key) || /token/i.test(key) || jsonHasSensitiveKey(child));
}

export default {
  async fetch(request, env) {
    const url = new URL(request.url);
    const bytes = await bodyBytes(request);
    const contentType = request.headers.get('content-type')?.split(';', 1)[0].trim().toLowerCase();
    let leaked = request.headers.has('authorization') || request.headers.has('cookie') ||
      [...url.searchParams.keys()].some(key => sensitive.test(key) || /token/i.test(key)) || bytes === null;
    if (!leaked && bytes?.byteLength) {
      const text = new TextDecoder().decode(bytes);
      if (contentType === 'application/x-www-form-urlencoded') leaked = [...new URLSearchParams(text).keys()].some(key => sensitive.test(key) || /token/i.test(key));
      else if (contentType === 'application/json') {
        try { leaked = jsonHasSensitiveKey(JSON.parse(text)); } catch { leaked = true; }
      } else if (contentType === 'multipart/form-data') {
        leaked = [...text.matchAll(/name="([^"]+)"/g)].some(([, key]) => key.split(/[^a-z0-9_-]+/i).some(part => sensitive.test(part) || /token/i.test(part)));
      } else leaked = /(?:^|[?&{\s,"'])(?:code|state|verifier|code_verifier|authorization|password|secret|client_secret|[^\s=:&"']*token[^\s=:&"']*)\s*(?:=|:)/i.test(text);
    }
    if (leaked) return Response.json({ leaked: true }, { status: 599, headers: { 'x-preview-origin': 'pages-leak' } });

    const asset = await env.ASSETS.fetch(new Request(new URL('/', request.url), { method: request.method === 'HEAD' ? 'HEAD' : 'GET' }));
    const headers = new Headers(asset.headers);
    headers.set('x-preview-origin', 'pages');
    headers.set('x-origin-url', url.pathname + url.search);
    headers.set('x-origin-method', request.method);
    headers.set('x-origin-body-sha256', await crypto.subtle.digest('SHA-256', bytes).then(hash =>
      [...new Uint8Array(hash)].map(byte => byte.toString(16).padStart(2, '0')).join('')));
    return new Response(request.method === 'HEAD' ? null : asset.body, { status: asset.status, headers });
  },
};
