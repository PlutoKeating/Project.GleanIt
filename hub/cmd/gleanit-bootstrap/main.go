// SPDX-License-Identifier: AGPL-3.0-only

package main

import (
	"context"
	"fmt"
	"io"
	"os"
	"os/signal"
	"syscall"
	"time"

	"gleanit-hub/internal/bootstrap"
)

func main() {
	ctx, stop := signal.NotifyContext(context.Background(), syscall.SIGINT, syscall.SIGTERM)
	defer stop()
	os.Exit(run(ctx, os.Args[1:], os.LookupEnv, os.Stderr))
}

func run(ctx context.Context, args []string, lookup func(string) (string, bool), output io.Writer) int {
	if len(args) > 1 || (len(args) == 1 && args[0] != "healthcheck") {
		fmt.Fprintln(output, "usage: gleanit-bootstrap [healthcheck]")
		return 2
	}
	cfg, err := bootstrap.LoadConfig(lookup)
	if err != nil {
		fmt.Fprintln(output, err)
		return 1
	}
	if len(args) == 1 {
		if err := bootstrap.Healthcheck(ctx, cfg); err != nil {
			fmt.Fprintln(output, "healthcheck failed:", err)
			return 1
		}
		return 0
	}
	s, err := bootstrap.Start(cfg)
	if err != nil {
		fmt.Fprintln(output, "bootstrap start failed:", err)
		return 1
	}
	fmt.Fprintf(output, "gleanit-bootstrap listening on %s (tls=%t)\n", s.Addr(), cfg.TLS)
	if addr := s.QADAddr(); addr != nil {
		fmt.Fprintf(output, "QAD listening on %s/udp; public reachability requires an external probe\n", addr)
	} else {
		fmt.Fprintln(output, "QAD disabled; no public address discovery provided")
	}
	exit := 0
	select {
	case <-ctx.Done():
	case <-s.Done():
		if err := s.Err(); err != nil {
			fmt.Fprintln(output, "bootstrap serve failed:", err)
			exit = 1
		}
	}
	shutdown, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	if err := s.Close(shutdown); err != nil {
		fmt.Fprintln(output, "bootstrap shutdown:", err)
		exit = 1
	}
	return exit
}
