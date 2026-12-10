"""Publish a locally built and signed release (scripts/release.sh). Never build, sign or select channels.

  inventory DIST --tag vX.Y.Z                                 unsigned build has exactly the expected assets
  github    DIST --tag vX.Y.Z                                 public GitHub archive; notes from CHANGELOG.md
  r2-plan   DIST --tag vX.Y.Z --commit SHA --artifact-id N    offline writer input
  r2        DIST --tag vX.Y.Z                                 writer input bound to the published GitHub archive
"""
import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile


ROLES = ['linux-x64.tar.gz', 'linux-arm64.tar.gz']


def installer_key():
    installer = Path(__file__).with_name('install.sh').read_text()
    raw, = re.findall(r'^RELEASE_PUBKEY="([A-Za-z0-9_-]{43})"$', installer, re.M)
    return bytes.fromhex('302a300506032b6570032100') + base64.urlsafe_b64decode(raw + '=')


def inventory(dist, tag, signed):
    number = r'(?:0|[1-9][0-9]*)'
    ident = rf'(?:{number}|[0-9A-Za-z-]*[A-Za-z-][0-9A-Za-z-]*)'
    if not re.fullmatch(rf'v{number}\.{number}\.{number}(?:-{ident}(?:\.{ident})*)?', tag):
        raise ValueError('invalid release tag')
    names = {f'gleanit-{tag[1:]}-{role}' for role in ROLES}
    paths = sorted(dist.iterdir())
    if ({p.name for p in paths} != (names | {'SHA256SUMS', 'SHA256SUMS.sig'} if signed else names) or
            any(p.is_symlink() or not p.is_file() or not p.stat().st_size for p in paths)):
        raise ValueError('invalid release inventory: missing, unexpected or empty file')
    return names, paths


def batch(dist, tag, commit, artifact_id, public_der):
    """Verify the signed bytes before describing any local file to either destination."""
    if not (re.fullmatch('[0-9a-f]{40}', commit) and re.fullmatch('[1-9][0-9]*', artifact_id)):
        raise ValueError('invalid batch identity')
    names, paths = inventory(dist, tag, signed=True)
    with tempfile.TemporaryDirectory() as tmp:
        key, sig = Path(tmp)/'public.der', Path(tmp)/'signature'
        key.write_bytes(public_der)
        sig.write_bytes(base64.b64decode((dist/'SHA256SUMS.sig').read_bytes(), validate=True))
        verify = subprocess.run(['openssl', 'pkeyutl', '-verify', '-pubin', '-keyform', 'DER', '-inkey', key,
                                 '-rawin', '-in', dist/'SHA256SUMS', '-sigfile', sig], capture_output=True)
        if verify.returncode: raise ValueError('invalid manifest signature')
    files, expected = [], []
    for p in paths:
        with p.open('rb') as f:
            digest = hashlib.file_digest(f, 'sha256').hexdigest()
        files.append(dict(key=f'files/{tag}/{p.name}', name=p.name, size=p.stat().st_size, sha256=digest))
        if p.name in names: expected.append(f'{digest}  {p.name}')
        if p.name == 'SHA256SUMS': manifest_digest = digest
    # Manifest order is not semantic (signer's locale); duplicates, extra records and CRLF are.
    lines = (dist/'SHA256SUMS').read_bytes().decode('ascii').split('\n')
    if lines[-2:] != [f'commit {commit} {tag}', ''] or sorted(lines[:-2]) != sorted(expected):
        raise ValueError('signed inventory does not match this tag, commit and payload')
    return dict(schemaVersion=1, product='gleanit', version=tag, sourceCommit=commit,
                artifactId=artifact_id, manifestSha256=manifest_digest, files=files)


def archive(gh, dist, intent, notes):
    tag = intent['version']
    def view(): return json.loads(gh('release', 'view', tag, '--json', 'apiUrl,tagName'))
    try:
        release = view()
    except subprocess.CalledProcessError as exc:
        if exc.stderr.strip() != 'release not found': raise
        prerelease = ['--prerelease'] if '-' in tag else []
        gh('release', 'create', tag, '--verify-tag', '--draft', '--title', f'GleanIt {tag[1:]}',
           '--notes-file', str(notes), *prerelease)
        release = view()
    release_id = release['apiUrl'].rsplit('/', 1)[-1]
    if release['tagName'] != tag or not re.fullmatch('[1-9][0-9]*', release_id):
        raise ValueError('unexpected GitHub release identity')
    expected = {f['name']: f for f in intent['files']}

    def inventory():
        remote = json.loads(gh('api', 'repos/{owner}/{repo}/releases/' + release_id))
        if (remote['tag_name'] != tag or str(remote['id']) != release_id or type(remote['draft']) is not bool
                or not isinstance(remote['assets'], list)):
            raise ValueError('unexpected GitHub release inventory')
        missing = expected.copy()
        for asset in remote['assets']:
            f = missing.pop(asset['name'], None)
            if (not f or asset['state'] != 'uploaded' or asset['size'] != f['size']
                    or asset.get('digest') != 'sha256:' + f['sha256']):
                raise ValueError(f"release {release_id}: conflicting asset {asset['name']}; refusing replacement")
        return missing, remote['draft']

    missing, _ = inventory()
    for name in missing:
        gh('release', 'upload', tag, str(dist/name))  # default refuses to overwrite
    missing, draft = inventory()
    if missing: raise ValueError(f'release {release_id}: uploads not confirmed')
    if draft:
        gh('release', 'edit', tag, '--draft=false')
        if inventory() != ({}, False): raise ValueError('published release not confirmed')


def release_notes(version):
    """The CHANGELOG section of this version is the GitHub release body."""
    lines = Path(__file__).resolve().parents[1].joinpath('CHANGELOG.md').read_text(encoding='utf-8').splitlines()
    start = next((i + 1 for i, line in enumerate(lines) if re.match(rf'^## {re.escape(version)}(\s|$)', line)), None)
    if start is None: raise ValueError(f"CHANGELOG.md has no '## {version}' section")
    end = next((j for j in range(start, len(lines)) if lines[j].startswith('## ')), len(lines))
    body = '\n'.join(lines[start:end]).strip()
    if not body: raise ValueError(f"CHANGELOG.md '## {version}' section is empty")
    return body + '\n'


def gh(*args):
    result = subprocess.run(['gh', *args], text=True, capture_output=True)
    result.check_returncode()
    return result.stdout


def tag_commit(tag):
    return subprocess.check_output(['git', 'rev-parse', tag + '^{commit}'], text=True).strip()


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    targets = p.add_subparsers(dest='target', required=True)
    for target in ['inventory', 'github', 'r2-plan', 'r2']:
        sub = targets.add_parser(target)
        sub.add_argument('dist', type=Path)
        sub.add_argument('--tag', required=True)
        if target == 'r2-plan':
            for name in ('commit', 'artifact-id'): sub.add_argument('--' + name, required=True)
    a = p.parse_args()
    if a.target == 'inventory':
        inventory(a.dist, a.tag, signed=False)
    elif a.target == 'r2-plan':
        print(json.dumps(batch(a.dist, a.tag, a.commit, a.artifact_id, installer_key()), indent=2))
    elif a.target == 'github':
        intent = batch(a.dist, a.tag, tag_commit(a.tag), '1', installer_key())
        with tempfile.TemporaryDirectory() as tmp:
            notes = Path(tmp)/'notes.md'
            notes.write_text(release_notes(a.tag[1:]), encoding='utf-8')
            archive(gh, a.dist, intent, notes)
    else:
        release = json.loads(gh('release', 'view', a.tag, '--json', 'apiUrl,isDraft,tagName'))
        if release['isDraft'] or release['tagName'] != a.tag:
            raise ValueError('publish the GitHub archive of this tag first')
        intent = batch(a.dist, a.tag, tag_commit(a.tag), release['apiUrl'].rsplit('/', 1)[-1], installer_key())
        token = os.environ.get('GLEANIT_PUBLISH_TOKEN', '')
        if not token: raise ValueError('missing GLEANIT_PUBLISH_TOKEN (run through scripts/release.sh)')
        with tempfile.TemporaryDirectory() as tmp:
            plan = Path(tmp)/'plan.json'
            plan.write_text(json.dumps(intent, indent=2))
            env = dict(os.environ, GLEANIT_PUBLISH_TOKEN=token,
                       GLEANIT_WRITER_ORIGIN=os.environ.get('GLEANIT_WRITER_ORIGIN', 'https://gleanit.plutokeating.beer'))
            subprocess.run(['python3', Path(__file__).with_name('release_writer.py'), 'publish', plan, a.dist],
                           env=env, check=True)


if __name__ == '__main__': main()
