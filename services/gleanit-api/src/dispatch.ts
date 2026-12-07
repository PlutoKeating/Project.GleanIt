import routes from "../route-candidate.json";
import type { Env } from "./config";
import { parseStrictJson } from './http';

export type WorkerFetch = (request: Request, env: Env, ctx: ExecutionContext) => Promise<Response> | Response;
const MAX_FALLBACK_BODY_BYTES = 65_536;

export function ownsWorkerPath(pathname: string): boolean {
  return routes.workerPaths.some((pattern) =>
    pattern.endsWith("/*") ? pathname.startsWith(pattern.slice(0, -1)) : pathname === pattern,
  );
}

function sensitiveKey(key: string): boolean {
  const normalized = key.toLowerCase().replaceAll("-", "_").replaceAll(".", "_");
  return ["code", "state", "verifier", "code_verifier", "authorization", "password", "secret", "client_secret"].includes(normalized)
    || normalized.includes("token") || normalized.endsWith("_verifier") || normalized.endsWith("_password") || normalized.endsWith("_secret");
}

function jsonHasSensitiveKey(value: unknown): boolean {
  if (Array.isArray(value)) return value.some(jsonHasSensitiveKey);
  if (!value || typeof value !== "object") return false;
  return Object.entries(value).some(([key, child]) => sensitiveKey(key) || jsonHasSensitiveKey(child));
}

function rawHasSensitiveAssignment(text: string): boolean {
  return /(?:^|[?&{\s,"'])(?:code|state|verifier|code_verifier|authorization|password|secret|client_secret|[^\s=:&"']*token[^\s=:&"']*)\s*(?:=|:)/i.test(text);
}

function multipartHasSensitiveField(form: FormData): boolean {
  return [...form.keys()].some((key) => sensitiveKey(key)
    || key.split(/[^a-z0-9_-]+/i).filter(Boolean).some(sensitiveKey));
}

async function boundedBody(request: Request): Promise<Uint8Array | null> {
  if (!request.body) return new Uint8Array();
  const declared = Number(request.headers.get("content-length"));
  if (Number.isFinite(declared) && declared > MAX_FALLBACK_BODY_BYTES) return null;
  const reader = request.clone().body!.getReader();
  const chunks: Uint8Array[] = [];
  let size = 0;
  while (true) {
    const { done, value } = await reader.read();
    if (done) break;
    if (!value) continue;
    size += value.byteLength;
    if (size > MAX_FALLBACK_BODY_BYTES) { void reader.cancel().catch(() => undefined); return null; }
    chunks.push(value);
  }
  const bytes = new Uint8Array(size);
  let offset = 0;
  for (const chunk of chunks) { bytes.set(chunk, offset); offset += chunk.byteLength; }
  return bytes;
}

async function hasSensitiveFallbackData(request: Request, url: URL): Promise<boolean> {
  if (request.headers.has("authorization") || request.headers.has("cookie")) return true;
  if ([...url.searchParams.keys()].some(sensitiveKey)) return true;
  let bytes: Uint8Array | null;
  try { bytes = await boundedBody(request); } catch { return true; }
  if (bytes === null) return true;
  if (bytes.byteLength === 0) return false;
  const contentType = request.headers.get("content-type")?.split(";", 1).at(0)?.trim().toLowerCase();
  const text = new TextDecoder().decode(bytes);
  if (contentType === "application/x-www-form-urlencoded") return [...new URLSearchParams(text).keys()].some(sensitiveKey);
  if (contentType === "application/json" || contentType?.endsWith("+json")) {
    try { return jsonHasSensitiveKey(parseStrictJson(text)); } catch { return true; }
  }
  if (contentType === "multipart/form-data") {
    try { return multipartHasSensitiveField(await request.clone().formData()); } catch { return true; }
  }
  return rawHasSensitiveAssignment(text);
}

export async function dispatch(
  request: Request,
  env: Env,
  ctx: ExecutionContext,
  backendFetch: WorkerFetch,
  originFetch: (request: Request) => Promise<Response> = globalThis.fetch,
): Promise<Response> {
  const url = new URL(request.url);
  if (ownsWorkerPath(url.pathname)) return await backendFetch(request, env, ctx);
  if (await hasSensitiveFallbackData(request, url)) return Response.json({ detail: "not found" }, { status: 404 });
  if (url.hostname !== routes.host && url.hostname !== "localhost" && url.hostname !== "127.0.0.1") {
    return Response.json({ detail: "misdirected request" }, { status: 421 });
  }
  if (env.PAGES_ORIGIN) return env.PAGES_ORIGIN.fetch(request);
  return originFetch(request);
}
