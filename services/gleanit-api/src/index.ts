import { makeApp } from "./app";
import { cloudflareEnv, type CloudflareEnv } from './cloudflare';
import { dispatch } from "./dispatch";
export { DeviceRegistry } from './cloudflare';
export { dispatch, ownsWorkerPath } from "./dispatch";

export default {
  fetch(request: Request, env: CloudflareEnv, ctx: ExecutionContext): Promise<Response> {
    return Promise.resolve(dispatch(
      request,
      cloudflareEnv(env),
      ctx,
      (backendRequest, backendEnv, backendCtx) => makeApp(backendEnv).fetch(backendRequest, backendEnv, backendCtx),
    ));
  },
};
