/** `glit hook --host dsh` 的默认上限；宿主给钩子的时间更长，这里先一步放弃。 */
export declare const HOOK_TIMEOUT_MS = 4000;
/** 解析后的事件答复。 */
export type HookReply = Record<string, unknown>;
/** 一次调用的可注入形状（测试用假 glit，生产用真实 glit 路径）。 */
export interface HookOptions {
    /** 可执行文件路径；测试里可以换成 `process.execPath`。 */
    readonly command: string;
    /** 参数，默认 `["hook", "--host", "dsh"]`。 */
    readonly args?: readonly string[];
    /** 等待答复的时限，默认 {@link HOOK_TIMEOUT_MS}。 */
    readonly timeoutMs?: number;
}
/**
 * 运行一次钩子调用。
 * @param event 交给 glit 的宿主事件。
 * @param options 可执行文件、参数与时限。
 * @returns 解析后的答复；任何失败都是 null。
 */
export declare function runHook(event: unknown, options: HookOptions): Promise<HookReply | null>;
