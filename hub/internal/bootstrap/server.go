// SPDX-License-Identifier: AGPL-3.0-only

package bootstrap

import (
	"context"
	"encoding/json"
	"errors"
	"net"
	"net/http"
	"sync"
	"time"

	"gleanit-hub/internal/relay"
)

type Server struct {
	http      *http.Server
	relay     *relay.Server
	qad       *relay.QADServer
	listener  *connectionListener
	done      chan struct{}
	err       error // Written before done closes.
	closeOnce sync.Once
	requestMu sync.Mutex
	stopping  bool
	requests  sync.WaitGroup
}

func Start(cfg Config) (*Server, error) {
	if err := cfg.validate(); err != nil {
		return nil, err
	}
	tlsCfg, err := cfg.serverTLS()
	if err != nil {
		return nil, err
	}
	l, err := net.Listen("tcp", cfg.Addr)
	if err != nil {
		return nil, err
	}
	s := &Server{listener: &connectionListener{Listener: l, max: cfg.MaxConnections, conns: make(map[*trackedConn]struct{})}, done: make(chan struct{})}
	if cfg.QADAddr != "" {
		s.qad, err = relay.StartQADServer(cfg.QADAddr, tlsCfg)
		if err != nil {
			l.Close()
			return nil, err
		}
	}
	s.relay = relay.NewServer(relay.Config{QueueDepth: cfg.QueueDepth, EstablishTimeout: cfg.EstablishTimeout})
	mux := http.NewServeMux()
	s.relay.RegisterRoutes(mux)
	mux.HandleFunc("GET /healthz", func(w http.ResponseWriter, _ *http.Request) {
		qad := "disabled"
		if s.qad != nil {
			qad = "listening"
		}
		w.Header().Set("Content-Type", "application/json")
		w.Header().Set("Cache-Control", "no-store")
		_ = json.NewEncoder(w).Encode(health{Service: "gleanit-bootstrap", Status: "ok", QAD: qad})
	})
	handler := http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		s.requestMu.Lock()
		if s.stopping {
			s.requestMu.Unlock()
			http.Error(w, "bootstrap stopping", http.StatusServiceUnavailable)
			return
		}
		s.requests.Add(1)
		s.requestMu.Unlock()
		defer s.requests.Done()
		mux.ServeHTTP(w, r)
	})
	s.http = &http.Server{Handler: handler, ReadHeaderTimeout: 10 * time.Second,
		ReadTimeout: 30 * time.Second, WriteTimeout: 30 * time.Second, IdleTimeout: 60 * time.Second,
		MaxHeaderBytes: 16 * 1024, TLSConfig: tlsCfg}
	go func() {
		if cfg.TLS {
			s.err = s.http.ServeTLS(s.listener, "", "")
		} else {
			s.err = s.http.Serve(s.listener)
		}
		if errors.Is(s.err, http.ErrServerClosed) {
			s.err = nil
		}
		close(s.done)
	}()
	return s, nil
}

func (s *Server) Addr() net.Addr { return s.listener.Addr() }
func (s *Server) QADAddr() net.Addr {
	if s.qad == nil {
		return nil
	}
	return s.qad.Addr()
}
func (s *Server) Done() <-chan struct{} { return s.done }
func (s *Server) Err() error            { <-s.done; return s.err }

// Close stops HTTP handlers before waiting for relay goroutines. Tracking the
// underlying sockets also closes hijacked, not-yet-authenticated WebSockets.
func (s *Server) Close(ctx context.Context) error {
	var err error
	s.closeOnce.Do(func() {
		s.requestMu.Lock()
		s.stopping = true
		s.requestMu.Unlock()
		// No persistence or in-flight business transactions to drain. Closing
		// sockets first also interrupts idle HTTP headers and relay handshakes.
		s.listener.closeConnections()
		err = s.http.Shutdown(ctx)
		if err != nil {
			_ = s.http.Close()
		}
		s.requests.Wait() // Includes handlers that have already hijacked HTTP.
		_ = s.relay.Close()
		if s.qad != nil {
			_ = s.qad.Close()
		}
		<-s.done
	})
	return err
}

// Count TCP sockets, including TLS handshakes and hijacked WebSockets, until
// their actual Close. HTTP ConnState alone loses track of hijacked sockets.
type connectionListener struct {
	net.Listener
	mu     sync.Mutex
	max    int
	conns  map[*trackedConn]struct{}
	closed bool
}

type trackedConn struct {
	net.Conn
	owner *connectionListener
	once  sync.Once
}

func (l *connectionListener) Accept() (net.Conn, error) {
	for {
		c, err := l.Listener.Accept()
		if err != nil {
			return nil, err
		}
		l.mu.Lock()
		if l.closed || len(l.conns) >= l.max {
			l.mu.Unlock()
			c.Close()
			continue
		}
		tracked := &trackedConn{Conn: c, owner: l}
		l.conns[tracked] = struct{}{}
		l.mu.Unlock()
		return tracked, nil
	}
}

func (c *trackedConn) Close() error {
	err := c.Conn.Close()
	c.once.Do(func() { c.owner.mu.Lock(); delete(c.owner.conns, c); c.owner.mu.Unlock() })
	return err
}

func (l *connectionListener) closeConnections() {
	l.mu.Lock()
	l.closed = true
	conns := make([]*trackedConn, 0, len(l.conns))
	for c := range l.conns {
		conns = append(conns, c)
	}
	l.mu.Unlock()
	for _, c := range conns {
		_ = c.Close()
	}
}
