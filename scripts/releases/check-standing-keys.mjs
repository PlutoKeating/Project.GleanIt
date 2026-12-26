// release-kit check hook (release-kit.json): an installed client only trusts the rating keys it carries, so a release
// needs one for every agent in every season from now on for a year.
import { readFileSync } from 'node:fs';

const spec = name => JSON.parse(readFileSync(new URL(`../../spec/${name}.json`, import.meta.url), 'utf8'));
const { agents } = spec('agents'), { keys } = spec('standing-keys');
const now = new Date(), quarter = now.getUTCFullYear() * 4 + Math.floor(now.getUTCMonth() / 3);
const missing = [0, 1, 2, 3].flatMap(i => {
  const season = `${Math.floor((quarter + i) / 4)}Q${((quarter + i) % 4) + 1}`;
  return agents.filter(({ id }) => !/^[0-9a-f]{64}$/.test(keys[season]?.[id])).map(({ id }) => `${season} ${id}`);
});
if (missing.length) {
  console.error(`release check: spec/standing-keys.json has no key for ${missing.join(', ')}; run services/gleanit-api/scripts/standing-keys.mjs`);
  process.exit(1);
}
