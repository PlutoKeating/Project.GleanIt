// SPDX-License-Identifier: AGPL-3.0-only

package relay_test

import (
	"bytes"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/tls"
	"crypto/x509"
	"crypto/x509/pkix"
	"encoding/asn1"
	"math/big"
	"net"
	"testing"
	"time"

	"gleanit-hub/internal/relay"
)

// generateLargeChainCert builds root -> intermediate -> leaf where the
// intermediate carries a non-critical extension of several KiB. The TLS flight
// then needs more than 3x the client's 1200-byte Initial, which is exactly the
// anti-amplification regime that used to truncate the handshake.
func generateLargeChainCert(t *testing.T) (tls.Certificate, *x509.CertPool) {
	t.Helper()
	notBefore := time.Now().Add(-time.Hour)
	notAfter := time.Now().Add(time.Hour)

	rootKey, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		t.Fatalf("root key: %v", err)
	}
	rootTmpl := &x509.Certificate{
		SerialNumber:          big.NewInt(1),
		Subject:               pkix.Name{CommonName: "GleanIt QAD Test Root"},
		NotBefore:             notBefore,
		NotAfter:              notAfter,
		IsCA:                  true,
		BasicConstraintsValid: true,
		KeyUsage:              x509.KeyUsageCertSign | x509.KeyUsageCRLSign,
	}
	rootDER, err := x509.CreateCertificate(rand.Reader, rootTmpl, rootTmpl, &rootKey.PublicKey, rootKey)
	if err != nil {
		t.Fatalf("root cert: %v", err)
	}

	interKey, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		t.Fatalf("intermediate key: %v", err)
	}
	interTmpl := &x509.Certificate{
		SerialNumber:          big.NewInt(2),
		Subject:               pkix.Name{CommonName: "GleanIt QAD Test Intermediate"},
		NotBefore:             notBefore,
		NotAfter:              notAfter,
		IsCA:                  true,
		BasicConstraintsValid: true,
		KeyUsage:              x509.KeyUsageCertSign,
		ExtraExtensions: []pkix.Extension{{
			Id:    asn1.ObjectIdentifier{1, 3, 6, 1, 4, 1, 55555, 1},
			Value: bytes.Repeat([]byte{0x5a}, 3600),
		}},
	}
	interDER, err := x509.CreateCertificate(rand.Reader, interTmpl, rootTmpl, &interKey.PublicKey, rootKey)
	if err != nil {
		t.Fatalf("intermediate cert: %v", err)
	}

	leafKey, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		t.Fatalf("leaf key: %v", err)
	}
	leafTmpl := &x509.Certificate{
		SerialNumber: big.NewInt(3),
		Subject:      pkix.Name{CommonName: "localhost"},
		NotBefore:    notBefore,
		NotAfter:     notAfter,
		KeyUsage:     x509.KeyUsageDigitalSignature,
		ExtKeyUsage:  []x509.ExtKeyUsage{x509.ExtKeyUsageServerAuth},
		DNSNames:     []string{"localhost"},
		IPAddresses:  []net.IP{net.ParseIP("127.0.0.1")},
	}
	leafDER, err := x509.CreateCertificate(rand.Reader, leafTmpl, interTmpl, &leafKey.PublicKey, interKey)
	if err != nil {
		t.Fatalf("leaf cert: %v", err)
	}

	if len(interDER) < 3500 {
		t.Fatalf("intermediate certificate too small to exceed the 3x budget: %d bytes", len(interDER))
	}
	rootCert, err := x509.ParseCertificate(rootDER)
	if err != nil {
		t.Fatalf("parse root: %v", err)
	}
	roots := x509.NewCertPool()
	roots.AddCert(rootCert)
	return tls.Certificate{
		Certificate: [][]byte{leafDER, interDER},
		PrivateKey:  leafKey,
	}, roots
}

func startQADForTest(t *testing.T, cert tls.Certificate) *relay.QADServer {
	t.Helper()
	srv, err := relay.StartQADServer("127.0.0.1:0", &tls.Config{
		Certificates: []tls.Certificate{cert},
		MinVersion:   tls.VersionTLS13,
	})
	if err != nil {
		t.Fatalf("StartQADServer: %v", err)
	}
	t.Cleanup(func() { _ = srv.Close() })
	return srv
}

func assertObservedLoopback(t *testing.T, ip net.IP, port uint16, local *net.UDPAddr) {
	t.Helper()
	if len(ip) != 4 || !ip.Equal(net.ParseIP("127.0.0.1")) || int(port) != local.Port {
		t.Fatalf("observed address mismatch: got %s:%d (len=%d), want 127.0.0.1:%d", ip, port, len(ip), local.Port)
	}
}

// A certificate chain larger than 3x the client's single padded Initial used to
// stop at ~2850 CRYPTO bytes: the server dropped the rest and the peer never got
// OBSERVED_ADDRESS. The fix keeps the unsent range queued until the peer's
// Handshake ACK validates the address and lifts the budget.
func TestQADLargeCertificateChainCompletesUnderAmplificationBudget(t *testing.T) {
	cert, roots := generateLargeChainCert(t)
	srv := startQADForTest(t, cert)

	ip, port, local := runQADClientProbe(t, "udp4", srv.Addr().(*net.UDPAddr), nil, qadProbeOpts{
		roots:  roots,
		curves: []tls.CurveID{tls.X25519}, // one ~1200-byte Initial, like rustls
		// No packet loss: this case is purely about the anti-amplification queue.
		readTimeout: 8 * time.Second,
	})
	assertObservedLoopback(t, ip, port, local)

	stats := srv.Stats()
	if stats.Requests != 1 || stats.Reports != 1 {
		t.Fatalf("stats = %+v, want 1 request and 1 report", stats)
	}
}

// A single lost server handshake datagram must not stall the handshake: the
// server retransmits unacknowledged CRYPTO on its own timer.
func TestQADRetransmitsLostHandshakeDatagram(t *testing.T) {
	srv := startQADForTest(t, generateSelfSignedCert(t))

	dropped := false
	ip, port, local := runQADClientProbe(t, "udp4", srv.Addr().(*net.UDPAddr), nil, qadProbeOpts{
		dropDatagram: func(_ int, data []byte) bool {
			if dropped || len(data) < 20 || data[0]&0x80 == 0 {
				return false
			}
			if (data[0]&0x30)>>4 != 2 { // Handshake long-header packet
				return false
			}
			dropped = true
			return true
		},
		readTimeout: 8 * time.Second,
	})
	if !dropped {
		t.Fatal("test did not drop a server Handshake datagram")
	}
	assertObservedLoopback(t, ip, port, local)
}
