import { makeApp } from "./app";
import type { Env } from "./config";
import { dispatch } from "./dispatch";
export { DeviceRegistry } from './registry';
export { dispatch, ownsWorkerPath } from "./dispatch";

export default {
  fetch(request: Request, env: Env, ctx: ExecutionContext): Promise<Response> {
    return Promise.resolve(dispatch(
      request,
      env,
      ctx,
      (backendRequest, backendEnv, backendCtx) => makeApp(backendEnv).fetch(backendRequest, backendEnv, backendCtx),
    ));
  },
};
