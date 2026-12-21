// release-kit check hook (release-kit.json): the release is the Cargo workspace version, each platform's
// versionCode is major*10000 + minor*100 + patch, and the installer and gleanit-install carry the public key that
// release-kit.json signs the manifest for.
import { readFileSync } from 'node:fs';

const fail = message => { console.error(`release check: ${message}`); process.exit(1); };
const { RELEASE_VERSION: version, RELEASE_PLATFORMS: platforms } = process.env;

const cargo = /\[workspace\.package\][^[]*?\nversion\s*=\s*"([^"]+)"/.exec(readFileSync('Cargo.toml', 'utf8'))?.[1];
if (cargo !== version) fail(`Cargo.toml workspace version ${cargo} is not ${version}`);
const [major, minor, patch] = version.split('.').map(Number);
const release = JSON.parse(readFileSync('release.json', 'utf8'));
for (const p of platforms.split(' ')) {
  if (release[p].versionCode !== major * 10000 + minor * 100 + patch) fail(`${p}: versionCode is not ${major * 10000 + minor * 100 + patch}`);
}

const key = JSON.parse(readFileSync('release-kit.json', 'utf8')).signing.publicKey;
if (/RELEASE_PUBKEY="([^"]+)"/.exec(readFileSync('scripts/install.sh', 'utf8'))?.[1] !== key) fail('scripts/install.sh RELEASE_PUBKEY differs from signing.publicKey');
const bytes = /RELEASE_PUBKEY_RAW: \[u8; 32\] = \[([^\]]+)\]/.exec(readFileSync('crates/gleanit-install/src/lib.rs', 'utf8'))?.[1];
if (!bytes || Buffer.from(bytes.split(',').map(s => s.trim()).filter(Boolean).map(Number)).toString('base64url') !== key) {
  fail('crates/gleanit-install RELEASE_PUBKEY_RAW differs from signing.publicKey');
}
