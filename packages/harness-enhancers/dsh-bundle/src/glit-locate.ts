// 找到本机的 `glit`。
//
// 顺序（先到先得，全部失败才返回 null）：
//   1. `GLEANIT_GLIT` 环境变量——安装器或用户显式指定；
//   2. `<GLEANIT_HOME>/install/receipt.json` 里记下的路径；
//   3. 平台子包 `gleanit-dsh-bundle-<os>-<arch>` 携带的 `glit`（`require.resolve`）；
//   4. PATH 里的 `glit` / `glit.exe`（最后兜底，不作为可靠依赖）。
//
// 找到之后把路径写回 receipt.json，让下一次启动不必再猜。写不进去也不影响启动。

import { createRequire } from "node:module";
import { existsSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { dirname, join } from "node:path";

/** 查找所需的宿主事实，测试可注入。 */
export interface LocateOptions {
  readonly env?: Readonly<Record<string, string | undefined>>;
  readonly platform?: string;
  readonly arch?: string;
  /** 平台子包能否被解析；默认用 `require.resolve`。 */
  readonly resolvePackage?: (name: string) => string | null;
}

/** 一次查找的结果。 */
export interface LocatedGlit {
  /** `glit` 的绝对路径。 */
  readonly path: string;
  /** 命中的来源，写诊断用。 */
  readonly source: "env" | "receipt" | "platform-package" | "path";
}

const requireFromHere = createRequire(import.meta.url);

/** Windows 上 `%LOCALAPPDATA%\GleanIt`，其余 `~/.gleanit`。 */
export function gleanitHome(
  env: Readonly<Record<string, string | undefined>> = process.env,
): string {
  const explicit = env["GLEANIT_HOME"];
  if (typeof explicit === "string" && explicit !== "") return explicit;
  if ((env["OS"] ?? "").toLowerCase().startsWith("windows")) {
    const localAppData = env["LOCALAPPDATA"];
    if (typeof localAppData === "string" && localAppData !== "") {
      return join(localAppData, "GleanIt");
    }
  }
  return join(homedir(), ".gleanit");
}

/** `<GLEANIT_HOME>/install/receipt.json`。 */
export function receiptPath(env: Readonly<Record<string, string | undefined>> = process.env): string {
  return join(gleanitHome(env), "install", "receipt.json");
}

function isFile(path: string): boolean {
  try {
    return existsSync(path);
  } catch {
    return false;
  }
}

function readJson(path: string): Record<string, unknown> | null {
  try {
    const parsed: unknown = JSON.parse(readFileSync(path, "utf8"));
    if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) return null;
    return parsed as Record<string, unknown>;
  } catch {
    return null;
  }
}

function candidateNames(platform: string): readonly string[] {
  return platform === "win32" ? ["glit.exe", "glit"] : ["glit"];
}

/** 从 receipt 里读路径：显式字段优先，其次按安装布局推断。 */
function glitFromReceipt(receipt: Record<string, unknown>, platform: string): string | null {
  for (const key of ["glit_bin", "glit_path", "glit", "glitPath"]) {
    const value = receipt[key];
    if (typeof value === "string" && value !== "" && isFile(value)) return value;
  }
  const roots = [receipt["install_root"], receipt["program_root"], receipt["installRoot"]];
  const names = candidateNames(platform);
  for (const root of roots) {
    if (typeof root !== "string" || root === "") continue;
    for (const name of names) {
      for (const dir of ["bin", ".", "current"]) {
        const candidate = join(root, dir, name);
        if (isFile(candidate)) return candidate;
      }
    }
  }
  return null;
}

/** 平台子包里携带的 `glit`。 */
function glitFromPlatformPackage(
  platform: string,
  arch: string,
  resolvePackage: (name: string) => string | null,
): string | null {
  const name = "gleanit-dsh-bundle-" + platform + "-" + arch;
  const manifest = resolvePackage(name + "/package.json");
  if (manifest === null) return null;
  const dir = dirname(manifest);
  for (const candidate of candidateNames(platform)) {
    const path = join(dir, candidate);
    if (isFile(path)) return path;
  }
  return null;
}

/** PATH 里的 `glit`，最后兜底。 */
function glitFromPath(
  env: Readonly<Record<string, string | undefined>>,
  platform: string,
): string | null {
  const raw = env["PATH"] ?? env["Path"] ?? "";
  if (raw === "") return null;
  const names = candidateNames(platform);
  for (const dir of raw.split(platform === "win32" ? ";" : ":")) {
    if (dir === "") continue;
    for (const name of names) {
      const candidate = join(dir, name);
      if (isFile(candidate)) return candidate;
    }
  }
  return null;
}

/**
 * 找到 `glit`。
 * @param options 可注入的环境与平台事实。
 * @returns 命中的路径与来源；找不到时为 null。
 */
export function locateGlit(options: LocateOptions = {}): LocatedGlit | null {
  const env = options.env ?? process.env;
  const platform = options.platform ?? process.platform;
  const arch = options.arch ?? process.arch;
  const resolvePackage =
    options.resolvePackage ??
    ((name: string): string | null => {
      try {
        return requireFromHere.resolve(name);
      } catch {
        return null;
      }
    });

  const fromEnv = env["GLEANIT_GLIT"];
  if (typeof fromEnv === "string" && fromEnv !== "" && isFile(fromEnv)) {
    return { path: fromEnv, source: "env" };
  }

  const receipt = readJson(receiptPath(env));
  if (receipt !== null) {
    const fromReceipt = glitFromReceipt(receipt, platform);
    if (fromReceipt !== null) return { path: fromReceipt, source: "receipt" };
  }

  const fromPlatform = glitFromPlatformPackage(platform, arch, resolvePackage);
  if (fromPlatform !== null) return { path: fromPlatform, source: "platform-package" };

  const fromPath = glitFromPath(env, platform);
  if (fromPath !== null) return { path: fromPath, source: "path" };

  return null;
}

/**
 * 把找到的 `glit` 写回 receipt.json。只补齐已有回执，绝不新建半装状态。
 * @param glitPath 已找到的 `glit` 路径。
 * @param env 宿主环境。
 * @returns 是否真的写了文件。
 */
export function recordGlitPath(
  glitPath: string,
  env: Readonly<Record<string, string | undefined>> = process.env,
): boolean {
  const path = receiptPath(env);
  const receipt = readJson(path);
  if (receipt === null) return false;
  if (receipt["glit_path"] === glitPath) return false;
  const next = { ...receipt, glit_path: glitPath };
  const temp = path + ".tmp";
  try {
    writeFileSync(temp, JSON.stringify(next, null, 2) + "\n", "utf8");
    renameSync(temp, path);
    return true;
  } catch {
    return false;
  }
}
