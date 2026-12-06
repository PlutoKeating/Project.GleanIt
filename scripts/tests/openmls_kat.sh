#!/usr/bin/env bash
# External, serial KAT gate. Never invoke Cargo recursively from a Rust test.
# Usage: CARGO_TARGET_DIR=<existing target> bash scripts/tests/openmls_kat.sh prepare|test <evidence-dir>
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
exec python3 -I - "$ROOT" "$@" <<'PY'
import difflib
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess
import sys
import tarfile
import time
import tomllib

root = Path(sys.argv[1])
if len(sys.argv) != 4 or sys.argv[2] not in ('prepare', 'test'):
    sys.exit('usage: openmls_kat.sh prepare|test <evidence-dir>')
mode, evidence = sys.argv[2], Path(sys.argv[3]).resolve()
assert not evidence.is_relative_to(root), 'test sources must remain outside the repository'
evidence.mkdir(parents=True, exist_ok=True)
source = evidence / 'openmls-0.10.0-rc.1'
upstream = evidence / 'downloads'
upstream.mkdir(exist_ok=True)
implementation_commit = 'b792393d8a710632c42cce2a6462d99cac48363c'
vector_commit = 'd8f4c85cd43e8ee62723e4ba1d28ec618dd90562'
base = f'https://raw.githubusercontent.com/openmls/openmls/{vector_commit}/openmls/test_vectors/'
vectors = {
    'crypto-basics': ('e42d1ad35b6b863ae5f23093515e34abc24d8008c55336fd978c35fbcf7f9572', 1, 0),
    'welcome': ('06be9d5c99817ef2545e4b15b8e73fd9b604685a8e55b59ca168eda98e236502', 1, 0),
    'passive-client-welcome': ('92ebb04b67b1aca4290965ae363650921842ceebe275bd79a2733414078d849c', 8, 0),
    'passive-client-handling-commit': ('b24949fdf857bf79d511f57504a8bdc7ce3247eb199684745e439c11b1a1da21', 13, 26),
    'passive-client-random': ('0095d863e9d316872e237fc708debcd20ba2687ee905a3e831f97dd3e578d3c1', 1, 200),
}
lock_bytes = (root / 'Cargo.lock').read_bytes()
lock = tomllib.loads(lock_bytes.decode())
release = next(p for p in lock['package'] if p['name'] == 'openmls')
assert release['version'] == '0.10.0-rc.1'
assert release['source'] == 'registry+https://github.com/rust-lang/crates.io-index'
env = dict(os.environ)
env['CARGO_HOME'] = env.get('CARGO_HOME', str(Path.home() / '.cargo'))
env['RUSTUP_HOME'] = env.get('RUSTUP_HOME', str(Path.home() / '.rustup'))
env['CARGO_TARGET_DIR'] = str(Path(env.get('CARGO_TARGET_DIR', root / 'target')).resolve())
env['CARGO_BUILD_JOBS'] = '1'
inherited_toolchain = env.get('RUSTUP_TOOLCHAIN')
toolchain = tomllib.loads((root / 'rust-toolchain.toml').read_text())['toolchain']['channel']
env['RUSTUP_TOOLCHAIN'] = toolchain
def interrupted(signum, _frame):
    raise SystemExit(128 + signum)
signal.signal(signal.SIGTERM, interrupted)
for name, folder in [('HOME', 'os-home'), ('XDG_CONFIG_HOME', 'config'), ('XDG_DATA_HOME', 'data'),
                     ('XDG_CACHE_HOME', 'cache'), ('QUETZALCOATL_HOME', 'synthetic-home')]:
    env[name] = str(evidence / folder)
    Path(env[name]).mkdir(exist_ok=True)

def digest(data):
    return hashlib.sha256(data).hexdigest()

def available():
    # Both the existing target filesystem and temporary-source filesystem are bounded.
    return min(shutil.disk_usage(Path(env['CARGO_TARGET_DIR']).parent).free,
               shutil.disk_usage(evidence).free)

def run(args, name, cwd=source, offline=False):
    assert available() >= 2 * 1024**3, 'less than 2 GiB free before KAT command'
    command = args
    if offline:
        command = ['unshare', '-Urn', 'sh', '-ec',
                   'test -z "$(ip -4 route show default)"; test -z "$(ip -6 route show default)"; exec "$@"',
                   'sh', *args]
    print('COMMAND', json.dumps(command), flush=True)
    with (evidence / (name + '.log')).open('w') as output:
        process = subprocess.Popen(command, cwd=cwd, env=env, stdout=output,
                                   stderr=subprocess.STDOUT, start_new_session=True)
        minimum = available()
        try:
            while process.poll() is None:
                minimum = min(minimum, available())
                if minimum < 2 * 1024**3:
                    raise RuntimeError('2 GiB resource guard reached')
                time.sleep(1)
            code = process.returncode
        finally:
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGTERM)
                try:
                    process.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    os.killpg(process.pid, signal.SIGKILL)
                    process.wait()
            output.write(f'\nRESOURCE_MIN_AVAILABLE_BYTES={minimum}\n')
        if code:
            sys.exit(f'{name} failed ({code}); see {evidence / (name + ".log")}')

def download(url, path, checksum=None):
    if not path.exists():
        partial = path.with_suffix(path.suffix + '.part')
        subprocess.run(['curl', '-q', '-fLsS', '--max-time', '600', url, '-o', str(partial)],
                       env=env, check=True)
        partial.rename(path)
    data = path.read_bytes()
    if checksum:
        assert digest(data) == checksum, f'checksum mismatch: {path}'
    return data

# All commands run OUTSIDE the repository. Do not rely on rustup's directory
# discovery or change its global default. Missing toolchains fail offline.
run(['rustup', 'which', '--toolchain', toolchain, 'cargo'], mode + '-cargo-path', cwd=evidence, offline=True)
run(['rustup', 'show', 'active-toolchain'], mode + '-active-toolchain', cwd=evidence, offline=True)
run(['rustc', '--version', '--verbose'], mode + '-rustc-version', cwd=evidence, offline=True)
run(['cargo', '--version', '--verbose'], mode + '-cargo-version', cwd=evidence, offline=True)
active = (evidence / (mode + '-active-toolchain.log')).read_text().splitlines()[0]
assert active.split()[0].startswith(toolchain + '-'), 'external cwd selected a different toolchain'
(evidence / (mode + '-toolchain.json')).write_text(json.dumps({
    'repository_channel': toolchain, 'inherited_override': inherited_toolchain,
    'effective_override': env['RUSTUP_TOOLCHAIN'], 'external_cwd': str(evidence),
    'active_toolchain': active,
    'rustc': (evidence / (mode + '-rustc-version.log')).read_text(),
    'cargo': (evidence / (mode + '-cargo-version.log')).read_text(),
}, indent=2) + '\n')

if mode == 'prepare':
    assert not source.exists(), 'use a fresh evidence directory; never overwrite a previous KAT run'
    archive = upstream / 'openmls-0.10.0-rc.1.crate'
    download('https://static.crates.io/crates/openmls/openmls-0.10.0-rc.1.crate', archive, release['checksum'])
    with tarfile.open(archive) as tar:
        tar.extractall(evidence, filter='data')
    vcs = json.loads((source / '.cargo_vcs_info.json').read_text())
    assert vcs['git']['sha1'] == implementation_commit
    original = {p.relative_to(source): p.read_bytes() for p in source.rglob('*') if p.is_file()}
    vector_dir = source / 'test_vectors'
    vector_dir.mkdir(exist_ok=True)
    selection = {}
    for name, (checksum, count, epochs) in vectors.items():
        raw = download(base + name + '.json', upstream / (name + '.json'), checksum)
        data = json.loads(raw)
        indices = [i for i, case in enumerate(data) if case['cipher_suite'] == 1]
        selected = [data[i] for i in indices]
        assert indices == list(range(count)), (name, indices)
        assert sum(len(case.get('epochs', [])) for case in selected) == epochs
        (vector_dir / (name + '.json')).write_text(json.dumps(selected, indent=2) + '\n')
        selection[name] = {'source_sha256': checksum, 'indices': indices, 'cases': count, 'epochs': epochs}
    # Other upstream cfg(test) modules embed these fixtures at compile time only.
    # Keep genuine immutable upstream data; none of their tests are counted/executed by this gate.
    compile_vectors = {}
    for p in (source / 'src').rglob('*.rs'):
        for filename in re.findall(r'read_json!\("[^"]*/test_vectors/([^"/]+)"\)', p.read_text()):
            if (vector_dir / filename).exists():
                continue
            data = download(base + filename, upstream / filename)
            (vector_dir / filename).write_bytes(data)
            compile_vectors[filename] = digest(data)

    def edit(relative, before, after):
        p = source / relative
        text = p.read_text()
        assert text.count(before) == 1, (relative, before)
        p.write_text(text.replace(before, after))

    # A published upstream test names its own crate as `openmls::...`.
    # Supply that alias only under cfg(test), without touching the implementation.
    edit('src/lib.rs', '// === Testing ===',
         '#[cfg(test)]\nextern crate self as openmls;\n\n// === Testing ===')

    basic = 'src/ciphersuite/tests_and_kats/kat_crypto_basics.rs'
    edit(basic, '    let ciphersuite = Ciphersuite::try_from(test.cipher_suite).unwrap();',
         '    let ciphersuite = Ciphersuite::try_from(test.cipher_suite).unwrap();\n    assert_eq!(test.cipher_suite, 1);\n    assert!(provider.crypto().supported_ciphersuites().contains(&ciphersuite));')
    edit(basic, '    for test in tests {\n', '''    assert_eq!(tests.len(), 1);
    for test in tests {
        assert_eq!(test.cipher_suite, 1);
''')
    edit(basic, '\n#[test]\nfn read_test_vectors()', '\n#[test]\nfn gleanit_crypto_basics()')
    # Print only after all original runner assertions have completed.
    with (source / basic).open('a') as f:
        f.write('''
#[test]
fn gleanit_crypto_negative() {
    let tests: Vec<CryptoBasicsTestCase> = read_json!("../../../test_vectors/crypto-basics.json");
    let provider = OpenMlsRustCrypto::default();
    let mut invalid_signature = tests[0].clone();
    let mut signature = hex_to_bytes(&invalid_signature.sign_with_label.signature);
    signature[0] ^= 1;
    invalid_signature.sign_with_label.signature = bytes_to_hex(&signature);
    assert!(std::panic::catch_unwind(|| run_test_vector(invalid_signature, &provider)).is_err());
    let mut invalid_ciphertext = tests[0].clone();
    let mut ciphertext = hex_to_bytes(&invalid_ciphertext.encrypt_with_label.ciphertext);
    ciphertext[0] ^= 1;
    invalid_ciphertext.encrypt_with_label.ciphertext = bytes_to_hex(&ciphertext);
    assert!(std::panic::catch_unwind(|| run_test_vector(invalid_ciphertext, &provider)).is_err());
    println!("GLEANIT_KAT negative-crypto cases=2 epochs=0");
}
''')
    # The positive runner has no test-only expectation changes.
    edit(basic, '            Err(e) => panic!("Error while checking crypto basic test vector.\\n{e:?}"),\n        }\n    }\n}',
         '            Err(e) => panic!("Error while checking crypto basic test vector.\\n{e:?}"),\n        }\n    }\n    println!("GLEANIT_KAT crypto-basics cases=1 epochs=0");\n}')
    welcome = 'src/group/mls_group/tests_and_kats/kats/welcome.rs'
    edit(welcome, '    let cipher_suite = Ciphersuite::try_from(test_vector.cipher_suite).unwrap();',
         '    let cipher_suite = Ciphersuite::try_from(test_vector.cipher_suite).unwrap();\n    assert_eq!(test_vector.cipher_suite, 1);\n    provider.crypto().supports(cipher_suite).unwrap();')
    edit(welcome, 'fn test_read_vectors()', 'fn gleanit_welcome()')
    edit(welcome, '    for (i, test_vector) in test_vectors.into_iter().enumerate() {',
         '    assert_eq!(test_vectors.len(), 1);\n    for (i, test_vector) in test_vectors.into_iter().enumerate() {\n        assert_eq!(test_vector.cipher_suite, 1);')
    edit(welcome, '        println!()\n    }\n}', '        println!()\n    }\n    println!("GLEANIT_KAT welcome cases=1 epochs=0");\n}')
    with (source / welcome).open('a') as f:
        f.write('''
#[test]
fn gleanit_welcome_negative() {
    let mut tests: Vec<WelcomeTestVector> = read(TEST_VECTOR_PATH_READ);
    let mut invalid = tests.remove(0);
    *invalid.welcome.last_mut().unwrap() ^= 1;
    assert!(std::panic::catch_unwind(|| run_test_vector(invalid)).is_err());
    println!("GLEANIT_KAT negative-welcome cases=1 epochs=0");
}
''')
    passive = 'src/group/mls_group/tests_and_kats/kats/passive_client.rs'
    edit(passive, '    let cipher_suite = test_vector.cipher_suite.try_into().unwrap();',
         '    let cipher_suite = test_vector.cipher_suite.try_into().unwrap();\n    assert_eq!(test_vector.cipher_suite, 1);\n    provider.crypto().supports(cipher_suite).unwrap();')
    edit(passive, 'fn test_read_vectors()', 'fn gleanit_passive_client()')
    edit(passive, '            info!("# {file}");', '''            let (count, epochs) = match *file {
                "test_vectors/passive-client-welcome.json" => (8, 0),
                "test_vectors/passive-client-handling-commit.json" => (13, 26),
                "test_vectors/passive-client-random.json" => (1, 200),
                _ => panic!("unexpected vector file"),
            };
            assert_eq!(scenario.len(), count);
            assert_eq!(scenario.iter().map(|v| v.epochs.len()).sum::<usize>(), epochs);
            assert!(scenario.iter().all(|v| v.cipher_suite == 1));
            info!("# {file}");''')
    edit(passive, '                info!("## {i:04} END");\n            }',
         '                info!("## {i:04} END");\n            }\n            println!("GLEANIT_KAT {file} cases={count} epochs={epochs}");')
    # Use the application's resolved versions as the starting lock, not the upstream lock.
    (source / 'Cargo.lock').write_bytes(lock_bytes)
    manifest = source / 'Cargo.toml'
    run(['cargo', 'metadata', '--locked', '--offline', '--format-version', '1'],
        'prepare-application-metadata', cwd=root, offline=True)
    app = json.loads((evidence / 'prepare-application-metadata.log').read_text().split('\nRESOURCE_MIN_')[0])
    # Reproduce feature unification supplied by the application's other Dalek users.
    # These exact-version dev-only pins never alter the application's production manifest.
    extra = '\n[workspace]\n'
    for name in ('curve25519-dalek', 'ed25519-dalek'):
        package = next(p for p in app['packages'] if p['name'] == name)
        node = next(n for n in app['resolve']['nodes'] if n['id'] == package['id'])
        extra += f'\n[dev-dependencies.{name}]\nversion = "={package["version"]}"\ndefault-features = false\n'
        extra += 'features = ' + json.dumps(node['features']) + '\n'
    manifest.write_text(manifest.read_text() + extra)
    patch = []
    for relative, before in sorted(original.items()):
        after = (source / relative).read_bytes()
        if before != after and str(relative) != 'Cargo.lock':
            patch.extend(difflib.unified_diff(before.decode().splitlines(True), after.decode().splitlines(True),
                                             fromfile='published/' + str(relative), tofile='test-only/' + str(relative)))
    (evidence / 'test-wiring.patch').write_text(''.join(patch))
    source_hashes = {str(p.relative_to(source)): digest(p.read_bytes())
                     for p in source.rglob('*') if p.is_file() and p.name != 'Cargo.lock'}
    (evidence / 'provenance.json').write_text(json.dumps({
        'release_checksum': release['checksum'], 'implementation_commit': implementation_commit,
        'vector_commit': vector_commit, 'application_lock_sha256': digest(lock_bytes),
        'selection': selection, 'compile_only_vectors': compile_vectors, 'source_hashes': source_hashes,
    }, indent=2) + '\n')
    run(['cargo', 'fetch', '--manifest-path', str(manifest)], 'fetch')
    # Enable upstream test tooling during lock resolution, but never in the application manifest.
    run(['cargo', 'metadata', '--format-version', '1', '--features', 'test-utils'], 'metadata')
    run(['cargo', 'fetch', '--locked'], 'fetch-tools')
else:
    provenance = json.loads((evidence / 'provenance.json').read_text())
    assert provenance['application_lock_sha256'] == digest(lock_bytes), 'application lock changed; prepare fresh evidence'
    assert digest((upstream / 'openmls-0.10.0-rc.1.crate').read_bytes()) == release['checksum']
    for relative, checksum in provenance['source_hashes'].items():
        assert digest((source / relative).read_bytes()) == checksum, f'test source changed: {relative}'
    run(['cargo', 'metadata', '--locked', '--offline', '--format-version', '1', '--features', 'test-utils'], 'metadata-offline', offline=True)
    run(['cargo', 'metadata', '--locked', '--offline', '--format-version', '1'], 'application-metadata', cwd=root, offline=True)
    run(['cargo', 'tree', '--locked', '--offline', '--features', 'test-utils', '-e', 'features', '--target', 'all'], 'features', offline=True)
    # Source identity + dependency closure check is performed before executing any KAT.
    metadata = json.loads((evidence / 'metadata-offline.log').read_text().split('\nRESOURCE_MIN_')[0])
    application = json.loads((evidence / 'application-metadata.log').read_text().split('\nRESOURCE_MIN_')[0])
    packages = {p['id']: p for p in metadata['packages']}
    nodes = {n['id']: n for n in metadata['resolve']['nodes']}
    application_packages = {p['id']: p for p in application['packages']}
    application_nodes = {n['id']: n for n in application['resolve']['nodes']}
    application_by_version = {(p['name'], p['version']): ident for ident, p in application_packages.items()}
    pinned = {(p['name'], p['version']) for p in lock['package']}
    starts = [p['id'] for p in packages.values() if p['name'] in
              ('openmls_rust_crypto', 'openmls_memory_storage', 'openmls_traits')]
    seen, pending = set(), list(starts)
    while pending:
        ident = pending.pop()
        if ident in seen:
            continue
        seen.add(ident)
        pending.extend(d['pkg'] for d in nodes[ident]['deps'] if any(k['kind'] != 'dev' for k in d['dep_kinds']))
    closure = []
    def edges(node, mapping):
        return sorted((mapping[d['pkg']]['name'], mapping[d['pkg']]['version'])
                      for d in node['deps'] if any(k['kind'] != 'dev' for k in d['dep_kinds']))
    for ident in sorted(seen):
        p, node = packages[ident], nodes[ident]
        assert (p['name'], p['version']) in pinned, f'provider closure differs: {p["name"]} {p["version"]}'
        assert not set(node['features']) & {'crypto-debug', 'draft-ietf-mls-pq-ciphersuites', 'extensions-draft'}
        app_id = application_by_version[(p['name'], p['version'])]
        app_node = application_nodes[app_id]
        assert p['source'] == application_packages[app_id]['source']
        # Test tooling may enable helper-only optional deps; report every edge difference.
        closure.append({'name': p['name'], 'version': p['version'], 'features': node['features'],
                        'application_features': app_node['features'],
                        'test_edges': edges(node, packages),
                        'application_edges': edges(app_node, application_packages)})
        if p['name'] in ('hpke-rs', 'hpke-rs-crypto', 'hpke-rs-rust-crypto', 'curve25519-dalek',
                         'ed25519-dalek', 'x25519-dalek', 'p256', 'p384', 'k256', 'libcrux-sha3'):
            assert edges(node, packages) == edges(app_node, application_packages), f'crypto edges differ: {p["name"]}'
            assert node['features'] == app_node['features'], f'crypto features differ: {p["name"]}'
    (evidence / 'provider-closure.json').write_text(json.dumps(closure, indent=2) + '\n')
    run(['cargo', 'test', '--locked', '--offline', '-j1', '--lib', '--features', 'test-utils',
         'gleanit_', '--', '--nocapture', '--test-threads=1'], 'kats', offline=True)
    output = (evidence / 'kats.log').read_text()
    assert re.search(r'test result: ok\. 5 passed; 0 failed; 0 ignored;', output), 'exactly five harness tests must pass'
    expected = {name: (v[1], v[2]) for name, v in vectors.items()}
    expected.update({'negative-crypto': (2, 0), 'negative-welcome': (1, 0)})
    actual = {}
    for name, cases, epochs in re.findall(r'GLEANIT_KAT (\S+) cases=(\d+) epochs=(\d+)', output):
        name = name.removeprefix('test_vectors/').removesuffix('.json')
        assert name not in actual, f'duplicate counter: {name}'
        actual[name] = (int(cases), int(epochs))
    assert actual == expected, (actual, expected)
    (evidence / 'counts.json').write_text(json.dumps(actual, indent=2) + '\n')
    print('GLEANIT_KAT_RESULT', json.dumps(actual, sort_keys=True), flush=True)
PY
