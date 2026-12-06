export interface ToolsContext {
    readonly tools: {
        register(tool: unknown): void;
    };
}
export declare function callMcpTool(glit: string, tool: string, args: Record<string, unknown>, timeoutMs?: number): Promise<string>;
export declare function registerTools(ctx: ToolsContext, glit: string): void;
