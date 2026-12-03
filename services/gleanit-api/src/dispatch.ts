import routes from "../route-candidate.json";
import type { Env } from "./config";

export type WorkerFetch = (request: Request, env: Env, ctx: ExecutionContext) => Promise<Response> | Response;

export function ownsWorkerPath(pathname: string): boolean {
  return routes.workerPaths.some((pattern) =>
    pattern.endsWith("/*") ? pathname.startsWith(pattern.slice(0, -1)) : pathname === pattern,
  );
}

function hasSensitiveFallbackData(request: Request, url: URL): boolean {
  if (request.headers.has("authorization") || request.headers.has("cookie")) return true;
  return [...url.searchParams.keys()].some((key) => key.toLowerCase() === "code" || key.toLowerCase() === "state");
}

export function dispatch(
  request: Request,
  env: Env,
  ctx: ExecutionContext,
  backendFetch: WorkerFetch,
  originFetch: (request: Request) => Promise<Response> = globalThis.fetch,
): Promise<Response> | Response {
  const url = new URL(request.url);
  if (ownsWorkerPath(url.pathname)) return backendFetch(request, env, ctx);
  if (hasSensitiveFallbackData(request, url)) return Response.json({ detail: "not found" }, { status: 404 });
  if (url.hostname !== routes.host && url.hostname !== "localhost" && url.hostname !== "127.0.0.1") {
    return Response.json({ detail: "misdirected request" }, { status: 421 });
  }
  return originFetch(request);
}
