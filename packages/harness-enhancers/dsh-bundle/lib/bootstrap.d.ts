import { createPublicKey } from "node:crypto";
export declare const RELEASE_REPO = "PlutoKeating/Project.GleanIt";
/** 与 scripts/install.sh 的 RELEASE_PUBKEY 相同（base64url，raw 32 字节）。 */
export declare const RELEASE_PUBKEY = "QbWLzC1yhOWroLTHtHiAAvVWq1UtWDiQP--D9wHaLU8";
export interface RuntimePaths {
    readonly home: string;
    readonly installRoot: string;
    readonly receipt: string;
    readonly state: string;
}
export declare function runtimePaths(env?: NodeJS.ProcessEnv): RuntimePaths;
/** 把 raw Ed25519 公钥包装成 SPKI DER。 */
export declare function publicKeyFromRaw(raw: Buffer): ReturnType<typeof createPublicKey>;
export declare function verifyManifest(sums: Buffer, signature: Buffer, pubkeyBase64Url: string, expectedTag: string): boolean;
/** Node 的平台名到发布资产里的平台名：资产叫 `windows-x64.zip`，不是 `win32-x64.zip`。 */
export declare function assetPlatform(platform: NodeJS.Platform): string | null;
export declare function sha256(data: Buffer): string;
export declare function manifestDigest(sums: string, name: string): string | null;
interface BootstrapOptions {
    readonly version: string;
    readonly env?: NodeJS.ProcessEnv;
    readonly fetchImpl?: typeof fetch;
    readonly platform?: NodeJS.Platform;
    readonly arch?: string;
    readonly extract?: (archive: string, dir: string, platform: NodeJS.Platform) => Promise<void>;
    readonly runInstall?: (glit: string, args: string[]) => Promise<void>;
    /** 测试与镜像可用另一把公钥；生产默认内置发布公钥。 */
    readonly pubkey?: string;
}
export declare function extractArchive(archive: string, dir: string, platform: NodeJS.Platform): Promise<void>;
/** 后台引导；永不抛出。状态写到 install/bootstrap.json，dsh 下一轮继续可用。 */
export declare function bootstrap(options: BootstrapOptions): Promise<"ready" | "failed">;
export {};
