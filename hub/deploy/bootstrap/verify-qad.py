#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Run the existing QUIC wire client against bootstrap, with verified TLS.

Go's overlay reuses the relay test client without copying a second QUIC codec
into the repository or modifying relay files. All generated files are synthetic
and removed by TemporaryDirectory. Requires Python 3 and the Go toolchain.
"""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile

HUB = Path(__file__).resolve().parents[2]
SOURCE = HUB / "internal/relay/relay_test.go"
START = "func generateSelfSignedCert"
END = "// --- 运行计数"

HEADER = '''// SPDX-License-Identifier: AGPL-3.0-only
package bootstrap
import (
    "bytes"
    "context"
    "crypto/aes"
    "crypto/cipher"
    "crypto/ecdsa"
    "crypto/elliptic"
    "crypto/hkdf"
    "crypto/rand"
    "crypto/sha256"
    "crypto/tls"
    "crypto/x509"
    "crypto/x509/pkix"
    "encoding/binary"
    "encoding/hex"
    "encoding/pem"
    "fmt"
    "io"
    "math/big"
    "net"
    "os"
    "path/filepath"
    "testing"
    "time"
    "golang.org/x/crypto/chacha20"
    "golang.org/x/crypto/chacha20poly1305"
    "gleanit-hub/internal/relay"
)
var qadRoots = x509.NewCertPool()

// The shared client trusts only the synthetic certificate supplied to bootstrap.
func startBootstrapQAD(t *testing.T, addr string, tlsCfg *tls.Config) (*relay.QADServer, error) {
    t.Helper()
    cfg := testConfig(t)
    cfg.QADAddr = addr
    cfg.TLSServerName = "localhost"
    dir := t.TempDir()
    pair := tlsCfg.Certificates[0]
    cert, err := x509.ParseCertificate(pair.Certificate[0])
    if err != nil { return nil, err }
    qadRoots.AddCert(cert)
    certPEM := pem.EncodeToMemory(&pem.Block{Type:"CERTIFICATE", Bytes:pair.Certificate[0]})
    key, err := x509.MarshalPKCS8PrivateKey(pair.PrivateKey)
    if err != nil { return nil, err }
    cfg.TLSCertFile = filepath.Join(dir, "cert.pem")
    cfg.TLSCAFile = cfg.TLSCertFile
    cfg.TLSKeyFile = filepath.Join(dir, "key.pem")
    if err := os.WriteFile(cfg.TLSCertFile, certPEM, 0600); err != nil { return nil, err }
    if err := os.WriteFile(cfg.TLSKeyFile, pem.EncodeToMemory(&pem.Block{Type:"PRIVATE KEY", Bytes:key}), 0600); err != nil { return nil, err }
    srv, err := Start(cfg)
    if err != nil { return nil, err }
    t.Cleanup(func(){ if err := srv.Close(context.Background()); err != nil { t.Error(err) } })
    return srv.qad, nil
}
'''


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--address", help="existing QAD listener (no server is started)")
    parser.add_argument("--ca-file", help="synthetic CA for an existing listener; SAN must include localhost")
    parser.add_argument("--server-name", help="explicit TLS name for a deployed QAD listener")
    parser.add_argument("--system-roots", action="store_true", help="verify a deployed listener with system CAs")
    parser.add_argument("--require-global", action="store_true", help="require a public unicast address observation")
    args = parser.parse_args()
    if args.ca_file and args.system_roots:
        parser.error("choose --ca-file or --system-roots")
    if bool(args.address) != bool(args.ca_file or args.system_roots):
        parser.error("--address requires --ca-file or --system-roots")
    if args.server_name and not args.address:
        parser.error("--server-name requires --address")
    if args.system_roots and not args.server_name:
        parser.error("--system-roots requires an explicit --server-name")
    if args.require_global and not args.server_name:
        parser.error("--require-global requires --server-name and --address")
    source = SOURCE.read_text()
    wire = source[source.index(START):source.index(END)]
    wire += source[source.index("func TestQADStatsCountRequestsAndReports"):]
    assert wire.count("InsecureSkipVerify: true,") == 1
    wire = wire.replace("InsecureSkipVerify: true,", "RootCAs: qadRoots,")
    wire = wire.replace("relay.StartQADServer(", "startBootstrapQAD(t, ")
    wire = wire.replace("func TestQADUDPServer", "func TestBootstrapQADUDPServer")
    wire = wire.replace("func TestQADStatsCount", "func TestBootstrapQADStatsCount")
    # Fail instead of skipping if a tested listener cannot bind.
    wire = wire.replace('if qadDual, err := startBootstrapQAD(t, ":0", tlsCfg); err == nil {',
                        'qadDual, err := startBootstrapQAD(t, ":0", tlsCfg)\n'
                        'if err != nil { t.Fatal(err) }\n{')
    wire = wire.replace('if probe6, err := net.ListenUDP("udp6", &net.UDPAddr{IP: net.ParseIP("::1"), Port: 0}); err == nil {',
                        'probe6, err := net.ListenUDP("udp6", &net.UDPAddr{IP: net.ParseIP("::1"), Port: 0})\n'
                        'if err != nil { t.Fatal(err) }\n{')
    if args.address:
        wire += '''
func TestBootstrapQADExternal(t *testing.T) {
    if os.Getenv("BOOTSTRAP_TEST_SYSTEM_ROOTS") == "1" {
        roots, err := x509.SystemCertPool()
        if err != nil { t.Fatal(err) }
        qadRoots = roots
    } else {
        ca, err := os.ReadFile(os.Getenv("BOOTSTRAP_TEST_CA"))
        if err != nil { t.Fatal(err) }
        qadRoots = x509.NewCertPool()
        if !qadRoots.AppendCertsFromPEM(ca) { t.Fatal("invalid synthetic CA") }
    }
    addr, err := net.ResolveUDPAddr("udp4", os.Getenv("BOOTSTRAP_TEST_QAD"))
    if err != nil { t.Fatal(err) }
    ip, port, local := runQADClientProbe(t, "udp4", addr, nil)
    if os.Getenv("BOOTSTRAP_TEST_DEPLOYED") == "1" {
        if ip == nil || ip.IsUnspecified() || port == 0 { t.Fatal("missing QAD address observation") }
        if os.Getenv("BOOTSTRAP_TEST_REQUIRE_GLOBAL") == "1" &&
            (!ip.IsGlobalUnicast() || ip.IsPrivate() || ip.IsLoopback() ||
             (ip.To4() != nil && ip.To4()[0] == 100 && ip.To4()[1] >= 64 && ip.To4()[1] <= 127)) {
            t.Fatal("QAD did not report a public unicast address")
        }
        t.Log("verified QAD address observation received; endpoint address omitted")
    } else if !ip.Equal(net.ParseIP("127.0.0.1")) || int(port) != local.Port {
        t.Fatalf("observed address %s:%d does not match synthetic loopback client %v", ip, port, local)
    }
}
'''
    with tempfile.TemporaryDirectory(prefix="gleanit-bootstrap-qad-", dir="/tmp/opencode") as tmp:
        tmp = Path(tmp)
        env = os.environ.copy()
        # Preserve existing build/module caches, but never run with the user's HOME.
        for key in ("GOCACHE", "GOMODCACHE", "GOPATH"):
            env[key] = subprocess.check_output(["go", "env", key], cwd=HUB, text=True).strip()
        for key in ("HOME", "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "TMPDIR"):
            path = tmp / key.lower()
            path.mkdir()
            env[key] = str(path)
        env["CGO_ENABLED"] = "1"
        if args.address:
            env["BOOTSTRAP_TEST_QAD"] = args.address
            if args.ca_file:
                env["BOOTSTRAP_TEST_CA"] = str(Path(args.ca_file).resolve())
            env["BOOTSTRAP_TEST_SYSTEM_ROOTS"] = "1" if args.system_roots else "0"
            env["BOOTSTRAP_TEST_DEPLOYED"] = "1" if args.server_name else "0"
            env["BOOTSTRAP_TEST_REQUIRE_GLOBAL"] = "1" if args.require_global else "0"
        if args.server_name:
            env["BOOTSTRAP_TEST_SERVER_NAME"] = args.server_name
            wire = wire.replace('ServerName:         "localhost",', 'ServerName:         os.Getenv("BOOTSTRAP_TEST_SERVER_NAME"),')
        target = HUB / "internal/bootstrap/qad_wire_overlay_test.go"
        generated = tmp / "qad_test.go"
        overlay = tmp / "overlay.json"
        overlay.write_text(json.dumps({"Replace": {str(target): str(generated)}}))
        pattern = "^TestBootstrapQADExternal$" if args.address else "^TestBootstrapQAD"
        command = ["go", "test", "-race", "-count=1", "-overlay", str(overlay),
                   "./internal/bootstrap", "-run", pattern, "-v"]
        for name, body, expected in (
            ("trusted CA / matching SAN", wire, None),
            ("untrusted CA", wire.replace("RootCAs: qadRoots,", "RootCAs: x509.NewCertPool(),"), "unknown authority"),
            ("wrong SAN", wire.replace(
                'ServerName:         os.Getenv("BOOTSTRAP_TEST_SERVER_NAME"),' if args.server_name else 'ServerName:         "localhost",',
                'ServerName:         "wrong.test",'), "not wrong.test"),
        ):
            generated.write_text(HEADER + body)
            result = subprocess.run(command, cwd=HUB, env=env, capture_output=True, text=True)
            output = result.stdout + result.stderr
            print(f"QAD {name}: exit={result.returncode}")
            print(output, end="")
            if expected is None:
                marker = "TestBootstrapQADExternal" if args.address else "TestBootstrapQADUDPServer"
                if result.returncode != 0 or f"--- PASS: {marker}" not in output:
                    raise SystemExit("trusted QAD probe did not pass")
            elif result.returncode == 0 or expected not in output:
                raise SystemExit(f"QAD negative probe did not fail on {expected}")


if __name__ == "__main__":
    main()
