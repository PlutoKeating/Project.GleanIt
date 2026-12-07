import { expect, it } from 'vitest';
import { authorityBinding, controlOrigin } from '../src/onboarding';

it('matches the Rust ControlPlaneConfig length-prefixed SHA256 vector', () => {
  const args = ['https://registry.example.test:8443', 'https://identity.example.test/tenant', 'synthetic-runtime'] as const;
  const expected = '276c86ce3dae4a0578294383660a31de71ddb9cf713a3ded4520b1c4b35cd2b7';
  expect(authorityBinding(...args)).toBe(expected);
  expect(authorityBinding(args[0] + '/', args[1], args[2])).toBe(expected);
  expect(authorityBinding(args[0], args[1] + '/', args[2])).not.toBe(expected);
  expect(authorityBinding(args[0], args[1], args[2] + '-other')).not.toBe(expected);
});
it('rejects even empty query and fragment components like Rust ControlPlaneConfig', () => {
  for (const value of ['https://metadata.example/?', 'https://metadata.example/#']) expect(() => controlOrigin(value)).toThrow();
});
