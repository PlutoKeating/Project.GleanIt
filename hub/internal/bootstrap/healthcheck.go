// SPDX-License-Identifier: AGPL-3.0-only

package bootstrap

import (
	"context"
	"crypto/tls"
	"encoding/json"
	"fmt"
	"io"
	"net"
	"net/http"
	"time"
)

type health struct {
	Service string `json:"service"`
	Status  string `json:"status"`
	QAD     string `json:"qad"`
}

// Healthcheck verifies the local HTTP process, not public routing or P2P sync.
// ServerName permits dialing loopback while still verifying the configured SAN.
func Healthcheck(ctx context.Context, cfg Config) error {
	host, port, err := net.SplitHostPort(cfg.Addr)
	if err != nil {
		return err
	}
	if ip := net.ParseIP(host); host == "" || (ip != nil && ip.IsUnspecified()) {
		host = "127.0.0.1"
		if ip != nil && ip.To4() == nil {
			host = "::1"
		}
	}
	scheme := "http"
	if cfg.TLS {
		scheme = "https"
	}
	roots, err := cfg.roots()
	if err != nil {
		return err
	}
	transport := &http.Transport{TLSClientConfig: &tls.Config{MinVersion: tls.VersionTLS13, ServerName: cfg.TLSServerName, RootCAs: roots}}
	defer transport.CloseIdleConnections()
	client := &http.Client{Transport: transport, Timeout: 3 * time.Second,
		CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}
	req, err := http.NewRequestWithContext(ctx, "GET", scheme+"://"+net.JoinHostPort(host, port)+"/healthz", nil)
	if err != nil {
		return err
	}
	resp, err := client.Do(req)
	if err != nil {
		return err
	}
	defer resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		return fmt.Errorf("healthcheck HTTP %d", resp.StatusCode)
	}
	var body health
	if err := json.NewDecoder(io.LimitReader(resp.Body, 4096)).Decode(&body); err != nil {
		return err
	}
	if body.Service != "gleanit-bootstrap" || body.Status != "ok" {
		return fmt.Errorf("unexpected health response: service=%q status=%q", body.Service, body.Status)
	}
	return nil
}
