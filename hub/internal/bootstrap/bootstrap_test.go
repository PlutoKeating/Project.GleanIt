// SPDX-License-Identifier: AGPL-3.0-only

package bootstrap

import (
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/x509"
	"encoding/json"
	"encoding/pem"
	"math/big"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"testing"
	"time"
)

func testConfig(t *testing.T) Config {
	t.Helper()
	c, err := LoadConfig(func(string) (string, bool) { return "", false })
	if err != nil {
		t.Fatal(err)
	}
	c.Addr = "127.0.0.1:0"
	return c
}

// A short-lived synthetic CA and leaf; never uses a device identity or user files.
func certificateConfig(t *testing.T) Config {
	t.Helper()
	c := testConfig(t)
	dir := t.TempDir()
	key, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	ca := &x509.Certificate{SerialNumber: big.NewInt(1), IsCA: true, BasicConstraintsValid: true,
		NotBefore: time.Now().Add(-time.Hour), NotAfter: time.Now().Add(time.Hour),
		KeyUsage: x509.KeyUsageCertSign}
	caDER, err := x509.CreateCertificate(rand.Reader, ca, ca, &key.PublicKey, key)
	if err != nil {
		t.Fatal(err)
	}
	leaf := &x509.Certificate{SerialNumber: big.NewInt(2), DNSNames: []string{"bootstrap.test"},
		NotBefore: ca.NotBefore, NotAfter: ca.NotAfter,
		KeyUsage: x509.KeyUsageDigitalSignature, ExtKeyUsage: []x509.ExtKeyUsage{x509.ExtKeyUsageServerAuth}}
	der, err := x509.CreateCertificate(rand.Reader, leaf, ca, &key.PublicKey, key)
	if err != nil {
		t.Fatal(err)
	}
	keyDER, err := x509.MarshalECPrivateKey(key)
	if err != nil {
		t.Fatal(err)
	}
	write := func(name, kind string, data []byte) string {
		path := filepath.Join(dir, name)
		if err := os.WriteFile(path, pem.EncodeToMemory(&pem.Block{Type: kind, Bytes: data}), 0600); err != nil {
			t.Fatal(err)
		}
		return path
	}
	c.TLSCertFile = write("leaf.pem", "CERTIFICATE", der)
	c.TLSKeyFile = write("key.pem", "EC PRIVATE KEY", keyDER)
	c.TLSCAFile = write("ca.pem", "CERTIFICATE", caDER)
	c.TLSServerName = "bootstrap.test"
	c.TLS = true
	return c
}

func startTestServer(t *testing.T, cfg Config) *Server {
	t.Helper()
	s, err := Start(cfg)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		ctx, cancel := context.WithTimeout(context.Background(), 3*time.Second)
		defer cancel()
		if err := s.Close(ctx); err != nil {
			t.Error(err)
		}
	})
	return s
}

func TestOnlyBootstrapRoutesAndNoDataFiles(t *testing.T) {
	dir := t.TempDir()
	t.Setenv("HOME", dir)
	t.Setenv("XDG_CONFIG_HOME", dir)
	t.Setenv("GLEANIT_HOME", filepath.Join(dir, "must-not-exist"))
	t.Setenv("GLEANIT_HUB_DATA_DIR", filepath.Join(dir, "old-hub"))
	t.Chdir(dir)
	s := startTestServer(t, testConfig(t))
	client := &http.Client{Timeout: time.Second}
	for path, want := range map[string]int{
		"/healthz": 200, "/ping": 200, "/generate_204": 204, "/relay": 400,
		"/": 404, "/metrics": 404, "/v1/meta": 404,
		"/v1/auth/register": 404, "/v1/auth/login": 404, "/v1/accounts": 404,
		"/v1/agents/a/packs": 404, "/v1/agents/a/sealed-keys": 404,
		"/v1/recovery": 404, "/v1/groups/g/commits": 404,
		"/v1/webhooks/telegram": 404, "/v1/lease": 404, "/blobs/test": 404,
		"/v1/auth/passkey/register/begin": 404, "/v1/auth/passkey/register/finish": 404,
		"/v1/auth/passkey/login/begin": 404, "/v1/auth/passkey/login/finish": 404,
		"/v1/auth/opaque/register/init": 404, "/v1/auth/opaque/register/finish": 404,
		"/v1/auth/opaque/login/start": 404, "/v1/auth/opaque/login/finish": 404,
		"/v1/auth/oidc/begin": 404, "/v1/auth/oidc/callback": 404, "/v1/auth/events": 404,
		"/v1/auth/slots/a/hardware_local": 404, "/v1/auth/slots/a/channel_ingress": 404,
		"/v1/auth/slots/a": 404, "/v1/auth/devices": 404, "/v1/auth/devices/revoke": 404,
		"/v1/auth/devices/a":      404,
		"/v1/auth/guardian/setup": 404, "/v1/auth/guardian/recover/request": 404,
		"/v1/auth/guardian/recover/approve": 404, "/v1/auth/guardian/recover/r": 404,
		"/v1/pair/initiate": 404, "/v1/pair/join": 404, "/v1/pair/p": 404,
		"/v1/pair/approve": 404, "/v1/pair/complete": 404,
		"/v1/spine/a/packs/presign": 404, "/v1/spine/a/packs/commit": 404, "/v1/spine/a/packs": 404,
		"/v1/blobs/put/u": 404, "/v1/blobs/get/b": 404,
		"/v1/keys/a/d/key": 404, "/v1/keys/a/d": 404, "/v1/keys/a/key": 404,
		"/v1/recovery/a": 404, "/v1/groups": 404, "/v1/groups/g/members": 404,
		"/v1/groups/g/members/a": 404,
		"/v1/lease/acquire":      404, "/v1/lease/renew": 404, "/v1/lease/release": 404,
		"/v1/webhook/a/telegram": 404, "/v1/webhook/a/ingress": 404,
		"/v1/webhook/a/ingress/ack": 404, "/v1/webhook/a/status": 404,
	} {
		t.Run(path, func(t *testing.T) {
			resp, err := client.Get("http://" + s.Addr().String() + path)
			if err != nil {
				t.Fatal(err)
			}
			defer resp.Body.Close()
			if resp.StatusCode != want {
				t.Fatalf("status=%d want=%d", resp.StatusCode, want)
			}
			if want == http.StatusNotFound {
				for _, method := range []string{"POST", "PUT", "DELETE", "OPTIONS"} {
					req, _ := http.NewRequest(method, "http://"+s.Addr().String()+path, nil)
					res, err := client.Do(req)
					if err != nil {
						t.Fatal(err)
					}
					res.Body.Close()
					if res.StatusCode != 404 {
						t.Fatalf("%s old route=%d", method, res.StatusCode)
					}
				}
			}
			if path == "/healthz" {
				var health map[string]any
				if err := json.NewDecoder(resp.Body).Decode(&health); err != nil {
					t.Fatal(err)
				}
				if health["service"] != "gleanit-bootstrap" || health["qad"] != "disabled" {
					t.Fatalf("health=%v", health)
				}
			}
		})
	}
	for _, method := range []string{"POST", "PUT", "DELETE", "OPTIONS"} {
		req, _ := http.NewRequest(method, "http://"+s.Addr().String()+"/v1/agents/a/packs", nil)
		resp, err := client.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		resp.Body.Close()
		if resp.StatusCode != 404 {
			t.Fatalf("%s old route=%d", method, resp.StatusCode)
		}
	}
	entries, err := os.ReadDir(dir)
	if err != nil || len(entries) != 0 {
		t.Fatalf("created user files: %v, %v", entries, err)
	}
}

func TestStrictConfiguration(t *testing.T) {
	for _, env := range []map[string]string{
		{"TLS_CERT_FILE": "cert"}, {"TLS_KEY_FILE": "key"}, {"TLS": "true"},
		{"QAD_ADDR": ":7842"}, {"TLS": "maybe"}, {"MAX_CONNECTIONS": "0"},
		{"MAX_CONNECTIONS": "bad"}, {"QUEUE_DEPTH": "-1"}, {"ESTABLISH_TIMEOUT": "0s"},
		{"ADDR": "bad"}, {"QAD_ADDR": "bad"},
	} {
		t.Run("invalid", func(t *testing.T) {
			_, err := LoadConfig(func(k string) (string, bool) { v, ok := env[k[len("GLEANIT_BOOTSTRAP_"):]]; return v, ok })
			if err == nil {
				t.Fatalf("accepted %v", env)
			}
		})
	}
}

func TestTLSAndQADRequireTrustedMatchingCertificate(t *testing.T) {
	cfg := certificateConfig(t)
	cfg.QADAddr = "127.0.0.1:0"
	s := startTestServer(t, cfg)
	if s.QADAddr() == nil {
		t.Fatal("QAD not listening")
	}
	cfg.Addr = s.Addr().String()
	if err := Healthcheck(context.Background(), cfg); err != nil {
		t.Fatal(err)
	}
	for name, mutate := range map[string]func(*Config){
		"untrusted":    func(c *Config) { c.TLSCAFile = "" },
		"wrong SAN":    func(c *Config) { c.TLSServerName = "wrong.test" },
		"missing key":  func(c *Config) { c.TLSKeyFile = "" },
		"missing cert": func(c *Config) { c.TLSCertFile = "" },
	} {
		t.Run(name, func(t *testing.T) {
			bad := cfg
			bad.Addr = "127.0.0.1:0"
			mutate(&bad)
			if srv, err := Start(bad); err == nil {
				srv.Close(context.Background())
				t.Fatal("accepted bad TLS")
			}
		})
	}
	// The local healthcheck still verifies the actual peer, including SAN.
	bad := cfg
	bad.TLSServerName = "wrong.test"
	if err := Healthcheck(context.Background(), bad); err == nil {
		t.Fatal("healthcheck skipped TLS verification")
	}
	bad = cfg
	bad.TLSCAFile = ""
	if err := Healthcheck(context.Background(), bad); err == nil {
		t.Fatal("healthcheck trusted unknown CA")
	}
}

func TestCertificateVerificationWithoutCachedLeaf(t *testing.T) {
	// crypto/tls documents Certificate.Leaf as optional, including with this
	// standard Go runtime setting. Validation must parse the actual certificate.
	t.Setenv("GODEBUG", "x509keypairleaf=0")
	startTestServer(t, certificateConfig(t))
}

func TestHealthcheckRejectsWrongServiceStatusAndRedirect(t *testing.T) {
	for _, tc := range []struct {
		status int
		body   string
	}{
		{503, `{"service":"gleanit-bootstrap","status":"ok"}`},
		{200, `{"service":"gleanit-hub","status":"ok"}`}, {200, `garbage`},
		{302, `{"service":"gleanit-bootstrap","status":"ok"}`},
	} {
		t.Run(http.StatusText(tc.status), func(t *testing.T) {
			s := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				w.Header().Set("Location", "/healthz")
				w.WriteHeader(tc.status)
				w.Write([]byte(tc.body))
			}))
			defer s.Close()
			cfg := testConfig(t)
			cfg.Addr = s.Listener.Addr().String()
			if err := Healthcheck(context.Background(), cfg); err == nil {
				t.Fatal("false healthy")
			}
		})
	}
	l, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	cfg := testConfig(t)
	cfg.Addr = l.Addr().String()
	l.Close()
	if err := Healthcheck(context.Background(), cfg); err == nil {
		t.Fatal("unreachable service healthy")
	}
}

func TestShutdownClosesIdleConnectionsAndReleasesPorts(t *testing.T) {
	cfg := certificateConfig(t)
	cfg.TLS = false
	cfg.QADAddr = "127.0.0.1:0"
	s := startTestServer(t, cfg)
	conn, err := net.Dial("tcp", s.Addr().String())
	if err != nil {
		t.Fatal(err)
	}
	defer conn.Close()
	if _, err := conn.Write([]byte("GET /")); err != nil {
		t.Fatal(err)
	}
	deadline := time.Now().Add(time.Second)
	for {
		s.listener.mu.Lock()
		accepted := len(s.listener.conns) > 0
		s.listener.mu.Unlock()
		if accepted {
			break
		}
		if time.Now().After(deadline) {
			t.Fatal("socket not accepted")
		}
		time.Sleep(time.Millisecond)
	}
	ctx, cancel := context.WithTimeout(context.Background(), 50*time.Millisecond)
	defer cancel()
	// An idle socket is deliberately held open; shutdown must still close it.
	if err := s.Close(ctx); err != nil {
		t.Fatalf("idle sockets must not prevent clean shutdown: %v", err)
	}
	conn.SetReadDeadline(time.Now().Add(time.Second))
	if _, err := conn.Read(make([]byte, 1)); err == nil {
		t.Fatal("connection survived shutdown")
	}
	tcp, err := net.Listen("tcp", s.Addr().String())
	if err != nil {
		t.Fatal(err)
	}
	tcp.Close()
	udp, err := net.ListenPacket("udp", s.QADAddr().String())
	if err != nil {
		t.Fatal(err)
	}
	udp.Close()
}
