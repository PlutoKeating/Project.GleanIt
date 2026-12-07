// SPDX-License-Identifier: AGPL-3.0-only

package bootstrap

import (
	"bufio"
	"bytes"
	"context"
	"crypto/ed25519"
	"crypto/tls"
	"fmt"
	"io"
	"net"
	"net/http"
	"testing"
	"time"

	"gleanit-hub/internal/relay"
)

// Only RFC 6455 framing lives here; iroh frames/signatures use the shared codec.
type wireClient struct {
	net.Conn
	reader *bufio.Reader
}

func openWS(t *testing.T, cfg Config, addr string) *wireClient {
	t.Helper()
	var c net.Conn
	var err error
	if cfg.TLS {
		roots, e := cfg.roots()
		if e != nil {
			t.Fatal(e)
		}
		c, err = tls.DialWithDialer(&net.Dialer{Timeout: time.Second}, "tcp", addr,
			&tls.Config{RootCAs: roots, ServerName: cfg.TLSServerName, MinVersion: tls.VersionTLS13})
	} else {
		c, err = net.DialTimeout("tcp", addr, time.Second)
	}
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { c.Close() })
	c.SetDeadline(time.Now().Add(3 * time.Second))
	_, err = fmt.Fprintf(c, "GET /relay HTTP/1.1\r\nHost: %s\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: AAECAwQFBgcICQoLDA0ODw==\r\nSec-WebSocket-Protocol: iroh-relay-v2\r\n\r\n", addr)
	if err != nil {
		t.Fatal(err)
	}
	r := bufio.NewReader(c)
	resp, err := http.ReadResponse(r, nil)
	if err != nil {
		t.Fatal(err)
	}
	if resp.StatusCode != 101 || resp.Header.Get("Sec-WebSocket-Protocol") != "iroh-relay-v2" {
		t.Fatalf("upgrade=%v", resp)
	}
	return &wireClient{Conn: c, reader: r}
}

func (c *wireClient) read(t *testing.T) []byte {
	t.Helper()
	var header [2]byte
	if _, err := io.ReadFull(c.reader, header[:]); err != nil {
		t.Fatal(err)
	}
	if header[0] != 0x82 || header[1] >= 126 {
		t.Fatalf("unexpected WS header %x", header)
	}
	data := make([]byte, int(header[1]))
	if _, err := io.ReadFull(c.reader, data); err != nil {
		t.Fatal(err)
	}
	return data
}

func (c *wireClient) write(t *testing.T, data []byte) {
	t.Helper()
	if len(data) >= 126 {
		t.Fatal("fixture frame too large")
	}
	mask := [4]byte{0x12, 0x34, 0x56, 0x78}
	frame := append([]byte{0x82, 0x80 | byte(len(data))}, mask[:]...)
	for i, b := range data {
		frame = append(frame, b^mask[i%4])
	}
	if _, err := c.Write(frame); err != nil {
		t.Fatal(err)
	}
}

func authenticate(t *testing.T, c *wireClient, seed byte, valid bool) [32]byte {
	t.Helper()
	challenge, err := relay.DecodeServerChallenge(c.read(t))
	if err != nil {
		t.Fatal(err)
	}
	key := ed25519.NewKeyFromSeed(bytes.Repeat([]byte{seed}, 32))
	var auth relay.ClientAuth
	copy(auth.PublicKey[:], key.Public().(ed25519.PublicKey))
	message := relay.ChallengeSigningMessage(challenge.Challenge)
	copy(auth.Signature[:], ed25519.Sign(key, message[:]))
	if !valid {
		auth.Signature[0] ^= 1
	}
	c.write(t, relay.EncodeClientAuth(auth))
	response := c.read(t)
	if valid {
		if err := relay.DecodeServerConfirmsAuth(response); err != nil {
			t.Fatal(err)
		}
	} else if denial, err := relay.DecodeServerDeniesAuth(response); err != nil || denial.Reason == "" {
		t.Fatalf("denial=%v err=%v", denial, err)
	}
	return auth.PublicKey
}

func TestRealWebSocketAuthenticationAndForwarding(t *testing.T) {
	for _, tlsEnabled := range []bool{false, true} {
		t.Run(fmt.Sprintf("TLS=%t", tlsEnabled), func(t *testing.T) {
			cfg := certificateConfig(t)
			cfg.TLS = tlsEnabled
			s := startTestServer(t, cfg)
			a := openWS(t, cfg, s.Addr().String())
			pubA := authenticate(t, a, 1, true)
			b := openWS(t, cfg, s.Addr().String())
			pubB := authenticate(t, b, 2, true)
			bad := openWS(t, cfg, s.Addr().String())
			authenticate(t, bad, 3, false)
			frame, err := relay.EncodeClientToRelayMsg(relay.ClientToRelayMsg{Type: relay.FrameClientToRelayDatagram,
				DstEndpointID: pubB, Datagrams: relay.Datagrams{Contents: []byte("synthetic bootstrap datagram")}})
			if err != nil {
				t.Fatal(err)
			}
			a.write(t, frame)
			got, err := relay.DecodeRelayToClientMsg(b.read(t), relay.ProtocolV2)
			if err != nil || got.RemoteEndpointID != pubA || string(got.Datagrams.Contents) != "synthetic bootstrap datagram" {
				t.Fatalf("forward=%v err=%v", got, err)
			}
		})
	}
}

func TestShutdownClosesUnauthenticatedWebSocket(t *testing.T) {
	cfg := testConfig(t)
	cfg.EstablishTimeout = time.Minute
	s := startTestServer(t, cfg)
	c := openWS(t, cfg, s.Addr().String())
	if _, err := relay.DecodeServerChallenge(c.read(t)); err != nil {
		t.Fatal(err)
	}
	done := make(chan error, 1)
	go func() { done <- s.Close(context.Background()) }()
	select {
	case err := <-done:
		if err != nil {
			t.Fatal(err)
		}
	case <-time.After(time.Second):
		c.Close()
		t.Fatal("shutdown waiting for unauthenticated relay timeout")
	}
}

func TestConnectionLimitIncludesHijackedSocketsAndReleasesCapacity(t *testing.T) {
	cfg := testConfig(t)
	cfg.MaxConnections = 1
	s := startTestServer(t, cfg)
	c := openWS(t, cfg, s.Addr().String())
	authenticate(t, c, 4, true)
	cfg.Addr = s.Addr().String()
	if err := Healthcheck(context.Background(), cfg); err == nil {
		t.Fatal("connection limit ignored hijacked socket")
	}
	c.Close()
	deadline := time.Now().Add(time.Second)
	for {
		if err := Healthcheck(context.Background(), cfg); err == nil {
			break
		}
		if time.Now().After(deadline) {
			t.Fatal("closed WebSocket leaked capacity")
		}
		time.Sleep(time.Millisecond)
	}
}
