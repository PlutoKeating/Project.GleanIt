import { describe, expect, it } from 'vitest';
import { parseStrictJson } from '../src/http';

describe('strict public JSON text boundary', () => {
  it.each([
    '{"height":{},"height":1}',
    '{"checkpoint":{"height":{"private_seed":"synthetic-secret"},"\\u0068eight":1}}',
    '{"array":[{"key":0,"\\u006bey":1}]}',
    '{"é":0,"e\\u0301":1}',
    '{"😀":0,"\\ud83d\\ude00":1}',
    '{"__proto__":0,"__proto__":1}',
    '{/* synthetic-secret */"ok":1}',
    '{"ok":1,}',
    '[1,]',
    '{"ok":1} {"ok":2}',
    '',
    '"synthetic-secret\\x"',
    '['.repeat(10000) + '0' + ']'.repeat(10000),
  ])('rejects ambiguous or invalid text without disclosing input: %#', text => {
    expect(() => parseStrictJson(text)).toThrow(new SyntaxError('invalid JSON'));
    try { parseStrictJson(text); } catch (error) {
      expect(String(error)).not.toContain('synthetic-secret');
      expect(error instanceof Error && error.cause).toBeUndefined();
    }
  });
  it('preserves standard JSON values and permits the same key in different objects', () => {
    const text = '{"objects":[{"key":1},{"key":2}],"zero":-0,"unicode":"e\\u0301","__proto__":{"allowed":true}}';
    expect(parseStrictJson(text)).toEqual(JSON.parse(text));
  });
});
