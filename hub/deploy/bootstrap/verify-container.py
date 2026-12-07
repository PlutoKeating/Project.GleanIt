#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Linux Docker acceptance: one disposable image/container, synthetic loopback only.

No existing containers, volumes or networks are modified. Host networking avoids
creating networks and publishes nothing: the service binds only ephemeral
127.0.0.1 sockets. Only the unique acceptance container/image are removed.
"""
import argparse
import json
import os
from pathlib import Path
import re
import socket
import subprocess
import tempfile
import time
import urllib.error
import urllib.request
import uuid

HUB = Path(__file__).resolve().parents[2]
BINARY = "/usr/local/bin/gleanit-bootstrap"

PROBE = '''package main
import ("errors"; "fmt"; "os"; "syscall")
func main() {
    if os.Getuid() != 65532 || os.Getgid() != 65532 { panic("unexpected runtime UID/GID") }
    err := os.WriteFile("/gleanit-bootstrap-readonly-probe", []byte("synthetic"), 0600)
    if !errors.Is(err, syscall.EROFS) { panic(fmt.Sprintf("root write: wanted EROFS, got %v", err)) }
    if _, err := os.Stat("/must-not-create-user-data"); !errors.Is(err, os.ErrNotExist) { panic("unexpected data path") }
    fmt.Println("UID=65532 GID=65532 ROOT_WRITE=EROFS DATA_PATH=absent")
}
'''


def run(command, env, expected=0, timeout=30):
    result = subprocess.run(command, env=env, cwd=HUB, capture_output=True, text=True, timeout=timeout)
    if result.returncode != expected:
        raise RuntimeError(f"{' '.join(command)}: exit={result.returncode}, expected={expected}\n{result.stdout}{result.stderr}")
    return result.stdout.strip()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--image", help="reuse and REMOVE a task-owned gleanit-bootstrap-acceptance:* image")
    args = parser.parse_args()
    token = uuid.uuid4().hex[:12]
    image = args.image or f"gleanit-bootstrap-acceptance:{token}"
    if not image.startswith("gleanit-bootstrap-acceptance:"):
        parser.error("only task-owned acceptance images may be used and removed")
    name = f"gleanit-bootstrap-acceptance-{token}"
    container_created = False
    image_owned = bool(args.image)
    with tempfile.TemporaryDirectory(prefix="gleanit-bootstrap-container-", dir="/tmp/opencode") as temp:
        root = Path(temp)
        env = os.environ.copy()
        for key in ("GOCACHE", "GOMODCACHE", "GOPATH"):
            env[key] = subprocess.check_output(["go", "env", key], cwd=HUB, text=True).strip()
        for key in ("HOME", "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "TMPDIR", "DOCKER_CONFIG"):
            path = root / key.lower()
            path.mkdir()
            env[key] = str(path)
        env["GOENV"] = "off"
        docker = lambda *cmd, **kw: run(["docker", *cmd], env, **kw)
        try:
            print("Docker", docker("info", "--format", "{{.ServerVersion}}"), flush=True)
            if not args.image:
                image_owned = True
                # One build attempt. A registry/network failure is a blocker, not a retry loop.
                docker("build", "--pull=false", "-t", image, "-f", "deploy/bootstrap/Dockerfile", ".", timeout=300)
                print("Dockerfile build exit=0", flush=True)
            image_info = json.loads(docker("image", "inspect", image))[0]
            assert image_info["Config"]["User"] == "65532:65532"
            assert not image_info["Config"].get("Volumes")
            print("IMAGE", image_info["Id"], "USER=65532:65532 VOLUMES=none", flush=True)

            fixtures = root / "fixtures"
            fixtures.mkdir(mode=0o755)
            # Nothing here is a real identity, private certificate or user config.
            run(["openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256",
                 "-noenc", "-days", "1", "-subj", "/CN=synthetic-bootstrap-ca", "-addext", "basicConstraints=critical,CA:TRUE",
                 "-keyout", str(fixtures / "ca.key"), "-out", str(fixtures / "ca.pem")], env)
            run(["openssl", "req", "-new", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-noenc",
                 "-subj", "/CN=localhost", "-keyout", str(fixtures / "leaf.key"), "-out", str(fixtures / "leaf.csr")], env)
            extensions = fixtures / "leaf.ext"
            extensions.write_text("subjectAltName=DNS:localhost,IP:127.0.0.1\nextendedKeyUsage=serverAuth\n")
            run(["openssl", "x509", "-req", "-days", "1", "-in", str(fixtures / "leaf.csr"),
                 "-CA", str(fixtures / "ca.pem"), "-CAkey", str(fixtures / "ca.key"), "-set_serial", "2",
                 "-extfile", str(extensions), "-out", str(fixtures / "leaf.pem")], env)
            # Synthetic key, readable only within the isolated 0700 host parent;
            # Docker binds the child directory for container UID 65532.
            (fixtures / "leaf.key").chmod(0o644)
            probe_src = root / "probe.go"
            probe_src.write_text(PROBE)
            run(["go", "build", "-o", str(fixtures / "probe"), str(probe_src)], {**env, "CGO_ENABLED": "0"}, timeout=120)
            for tls in (False, True):
                mode = "HTTPS" if tls else "HTTP"
                with socket.socket() as tcp_slot, socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as udp_slot:
                    tcp_slot.bind(("127.0.0.1", 0))
                    udp_slot.bind(("127.0.0.1", 0))
                    tcp_addr = f"127.0.0.1:{tcp_slot.getsockname()[1]}"
                    udp_addr = f"127.0.0.1:{udp_slot.getsockname()[1]}"
                options = ["run", "-d", "--name", name, "--network", "host", "--read-only", "--cap-drop", "ALL",
                           "--security-opt", "no-new-privileges:true", "--health-interval", "1s", "--health-start-period", "0s",
                           "--mount", f"type=bind,src={fixtures},dst=/test-fixtures,readonly",
                           "-e", f"GLEANIT_BOOTSTRAP_ADDR={tcp_addr}", "-e", "GLEANIT_HOME=/must-not-create-user-data"]
                if tls:
                    for key, value in {"TLS": "true", "TLS_CERT_FILE": "/test-fixtures/leaf.pem",
                                       "TLS_KEY_FILE": "/test-fixtures/leaf.key", "TLS_CA_FILE": "/test-fixtures/ca.pem",
                                       "TLS_SERVER_NAME": "localhost", "QAD_ADDR": udp_addr}.items():
                        options += ["-e", f"GLEANIT_BOOTSTRAP_{key}={value}"]
                options.append(image)
                docker(*options)
                container_created = True
                deadline = time.monotonic() + 15
                while True:
                    # Docker logs places the service's stderr on stderr.
                    result = subprocess.run(["docker", "logs", name], env=env, capture_output=True, text=True, check=True)
                    logs = result.stdout + result.stderr
                    tcp = re.search(r"listening on (127\.0\.0\.1:\d+) \(tls=", logs)
                    udp = re.search(r"QAD listening on (127\.0\.0\.1:\d+)/udp", logs)
                    if tcp and (udp or not tls):
                        break
                    if time.monotonic() > deadline:
                        raise RuntimeError(f"{mode} startup not ready: {logs}")
                    time.sleep(0.05)
                addr = tcp.group(1)
                info = json.loads(docker("inspect", name))[0]
                initial_changes = docker("diff", name)
                # Docker creates the bind target in a scratch rootfs before
                # applying the read-only mount. Only that fixture mountpoint is
                # allowed; runtime writes and any other paths must still fail.
                assert initial_changes in ("", "A /test-fixtures"), initial_changes
                assert info["HostConfig"]["ReadonlyRootfs"] is True
                assert info["Config"]["User"] == "65532:65532"
                assert len(info["Mounts"]) == 1 and info["Mounts"][0]["Type"] == "bind" and not info["Mounts"][0]["RW"]
                print(mode, docker("exec", name, "/test-fixtures/probe"), "DATA_VOLUMES=none", flush=True)
                while json.loads(docker("inspect", name))[0]["State"]["Health"]["Status"] != "healthy":
                    if time.monotonic() > deadline:
                        raise RuntimeError(f"{mode} Docker HEALTHCHECK did not become healthy")
                    time.sleep(0.1)
                print(mode, "Docker HEALTHCHECK=healthy", flush=True)
                docker("exec", "-e", f"GLEANIT_BOOTSTRAP_ADDR={addr}", name, BINARY, "healthcheck")
                print(mode, "healthcheck exit=0", flush=True)
                # Unused loopback port: a false positive must exit 1, not 0.
                with socket.socket() as free:
                    free.bind(("127.0.0.1", 0))
                    unused = free.getsockname()[1]
                    docker("exec", "-e", f"GLEANIT_BOOTSTRAP_ADDR=127.0.0.1:{unused}", name, BINARY, "healthcheck", expected=1)
                print(mode, "unreachable healthcheck exit=1", flush=True)
                if tls:
                    for key, value in (("TLS_SERVER_NAME", "wrong.test"), ("TLS_CA_FILE", "")):
                        docker("exec", "-e", f"GLEANIT_BOOTSTRAP_ADDR={addr}", "-e", f"GLEANIT_BOOTSTRAP_{key}={value}",
                               name, BINARY, "healthcheck", expected=1)
                        print(mode, key, "negative healthcheck exit=1", flush=True)
                    print(run(["python3", "deploy/bootstrap/verify-qad.py", "--address", udp.group(1),
                               "--ca-file", str(fixtures / "ca.pem")], env, timeout=120), flush=True)
                else:
                    for path in ("/v1/auth/devices", "/v1/spine/a/packs", "/v1/keys/a/d", "/v1/recovery/a", "/v1/groups", "/v1/webhook/a/status"):
                        try:
                            urllib.request.urlopen("http://" + addr + path, timeout=2)
                            raise AssertionError(f"legacy route accepted: {path}")
                        except urllib.error.HTTPError as error:
                            assert error.code == 404
                    print("HTTP legacy routes: 6/6 returned 404", flush=True)
                changes = docker("diff", name)
                assert changes == initial_changes, f"runtime filesystem changes: {changes!r}"
                docker("kill", "--signal=TERM", name)
                assert docker("wait", name, timeout=10) == "0"
                for address, kind in ((addr, socket.SOCK_STREAM), (udp.group(1) if udp else None, socket.SOCK_DGRAM)):
                    if address:
                        host, port = address.split(":")
                        with socket.socket(socket.AF_INET, kind) as released:
                            released.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
                            released.bind((host, int(port)))
                print(mode, "SIGTERM exit=0; TCP/UDP sockets released; no runtime filesystem changes", flush=True)
                docker("rm", name)
                container_created = False
            print("CONTAINER_ACCEPTANCE=PASS", flush=True)
        finally:
            if container_created:
                docker("rm", "-f", name)
            if image_owned:
                # Never remove parent images, caches, networks or volumes.
                result = subprocess.run(["docker", "image", "inspect", image], env=env, capture_output=True)
                if result.returncode == 0:
                    docker("image", "rm", image)
            print("task-owned container/image cleaned; shared caches retained", flush=True)


if __name__ == "__main__":
    main()
