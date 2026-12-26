import { defineConfig } from 'vitest/config';
export default defineConfig({ test: { environment: 'node', include: ['test/standing-cpu.measure.ts'], disableConsoleIntercept: true } });
