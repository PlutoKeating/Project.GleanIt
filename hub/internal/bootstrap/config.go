// SPDX-License-Identifier: AGPL-3.0-only

// Package bootstrap serves only in-memory connection bootstrap protocols.
package bootstrap

import (
	"crypto/tls"
	"crypto/x509"
	"errors"
	"fmt"
	"net"
	"os"
	"strconv"
	"strings"
	"time"
)

type Config struct {
	Addr             string
	TLS              bool
	TLSCertFile      string
	TLSKeyFile       string
	TLSServerName    string
	TLSCAFile        string
	QADAddr          string // Empty disables QAD; never generates a certificate.
	MaxConnections   int
	QueueDepth       int
	EstablishTimeout time.Duration
}

func LoadConfig(lookup func(string) (string, bool)) (Config, error) {
	get := func(key, fallback string) string {
		if v, ok := lookup("GLEANIT_BOOTSTRAP_" + key); ok {
			return strings.TrimSpace(v)
		}
		return fallback
	}
	c := Config{Addr: get("ADDR", "127.0.0.1:8443"),
		TLSCertFile: get("TLS_CERT_FILE", ""), TLSKeyFile: get("TLS_KEY_FILE", ""),
		TLSServerName: get("TLS_SERVER_NAME", ""), TLSCAFile: get("TLS_CA_FILE", ""),
		QADAddr: get("QAD_ADDR", "off")}
	if c.QADAddr == "off" {
		c.QADAddr = ""
	}
	var err error
	c.TLS, err = strconv.ParseBool(get("TLS", strconv.FormatBool(c.TLSCertFile != "")))
	if err != nil {
		return c, fmt.Errorf("GLEANIT_BOOTSTRAP_TLS: %w", err)
	}
	c.MaxConnections, err = strconv.Atoi(get("MAX_CONNECTIONS", "1024"))
	if err != nil {
		return c, fmt.Errorf("GLEANIT_BOOTSTRAP_MAX_CONNECTIONS: %w", err)
	}
	c.QueueDepth, err = strconv.Atoi(get("QUEUE_DEPTH", "64"))
	if err != nil {
		return c, fmt.Errorf("GLEANIT_BOOTSTRAP_QUEUE_DEPTH: %w", err)
	}
	c.EstablishTimeout, err = time.ParseDuration(get("ESTABLISH_TIMEOUT", "10s"))
	if err != nil {
		return c, fmt.Errorf("GLEANIT_BOOTSTRAP_ESTABLISH_TIMEOUT: %w", err)
	}
	return c, c.validate()
}

func (c Config) validate() error {
	for name, addr := range map[string]string{"ADDR": c.Addr, "QAD_ADDR": c.QADAddr} {
		if name == "QAD_ADDR" && addr == "" {
			continue
		}
		_, port, err := net.SplitHostPort(addr)
		if err != nil {
			return fmt.Errorf("GLEANIT_BOOTSTRAP_%s: %w", name, err)
		}
		p, err := strconv.Atoi(port)
		if err != nil || p < 0 || p > 65535 {
			return fmt.Errorf("GLEANIT_BOOTSTRAP_%s: invalid port", name)
		}
	}
	if (c.TLSCertFile == "") != (c.TLSKeyFile == "") {
		return errors.New("TLS_CERT_FILE and TLS_KEY_FILE must be set together")
	}
	if (c.TLS || c.QADAddr != "") && c.TLSCertFile == "" {
		return errors.New("HTTPS and QAD require a trusted TLS certificate pair")
	}
	if c.TLSCertFile != "" && c.TLSServerName == "" {
		return errors.New("TLS_SERVER_NAME is required with a certificate pair")
	}
	if c.MaxConnections <= 0 || c.QueueDepth <= 0 || c.EstablishTimeout <= 0 {
		return errors.New("MAX_CONNECTIONS, QUEUE_DEPTH and ESTABLISH_TIMEOUT must be positive")
	}
	return nil
}

func (c Config) roots() (*x509.CertPool, error) {
	if c.TLSCAFile == "" {
		return nil, nil
	} // System roots.
	pem, err := os.ReadFile(c.TLSCAFile)
	if err != nil {
		return nil, fmt.Errorf("read TLS_CA_FILE: %w", err)
	}
	pool := x509.NewCertPool()
	if !pool.AppendCertsFromPEM(pem) {
		return nil, errors.New("TLS_CA_FILE contains no certificates")
	}
	return pool, nil
}

func (c Config) serverTLS() (*tls.Config, error) {
	if c.TLSCertFile == "" {
		return nil, nil
	}
	pair, err := tls.LoadX509KeyPair(c.TLSCertFile, c.TLSKeyFile)
	if err != nil {
		return nil, fmt.Errorf("load TLS pair: %w", err)
	}
	roots, err := c.roots()
	if err != nil {
		return nil, err
	}
	chain := x509.NewCertPool()
	for _, der := range pair.Certificate[1:] {
		cert, err := x509.ParseCertificate(der)
		if err != nil {
			return nil, err
		}
		chain.AddCert(cert)
	}
	leaf, err := x509.ParseCertificate(pair.Certificate[0])
	if err != nil {
		return nil, err
	}
	if _, err := leaf.Verify(x509.VerifyOptions{DNSName: c.TLSServerName, Roots: roots, Intermediates: chain}); err != nil {
		return nil, fmt.Errorf("TLS certificate trust/SAN: %w", err)
	}
	return &tls.Config{MinVersion: tls.VersionTLS13, Certificates: []tls.Certificate{pair}, NextProtos: []string{"http/1.1"}}, nil
}
