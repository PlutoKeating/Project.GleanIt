// SPDX-License-Identifier: AGPL-3.0-only

package main

import (
	"bufio"
	"bytes"
	"context"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"syscall"
	"testing"
	"time"
)

func TestCommandExitCodes(t *testing.T) {
	for _, tc := range []struct {
		name   string
		args   []string
		status int
		body   string
		want   int
	}{
		{"healthy", []string{"healthcheck"}, 200, `{"service":"gleanit-bootstrap","status":"ok"}`, 0},
		{"unhealthy", []string{"healthcheck"}, 503, "", 1},
		{"wrong service", []string{"healthcheck"}, 200, `{"service":"gleanit-hub","status":"ok"}`, 1},
		{"unknown command", []string{"unknown"}, 200, "", 2},
		{"extra argument", []string{"healthcheck", "extra"}, 200, "", 2},
	} {
		t.Run(tc.name, func(t *testing.T) {
			s := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) { w.WriteHeader(tc.status); w.Write([]byte(tc.body)) }))
			defer s.Close()
			lookup := func(k string) (string, bool) {
				if k == "GLEANIT_BOOTSTRAP_ADDR" {
					return s.Listener.Addr().String(), true
				}
				return "", false
			}
			var output bytes.Buffer
			if got := run(context.Background(), tc.args, lookup, &output); got != tc.want {
				t.Fatalf("exit=%d want=%d output=%s", got, tc.want, &output)
			}
		})
	}
}

func TestIncompleteTLSFailsBeforeStart(t *testing.T) {
	lookup := func(k string) (string, bool) {
		if k == "GLEANIT_BOOTSTRAP_TLS_CERT_FILE" {
			return "missing.pem", true
		}
		return "", false
	}
	var output bytes.Buffer
	if got := run(context.Background(), nil, lookup, &output); got != 1 {
		t.Fatalf("exit=%d", got)
	}
}

func TestStaticBinaryHealthcheckSIGTERMAndNoData(t *testing.T) {
	bin := filepath.Join(t.TempDir(), "gleanit-bootstrap")
	build := exec.Command("go", "build", "-o", bin, ".")
	build.Env = append(os.Environ(), "CGO_ENABLED=0")
	if output, err := build.CombinedOutput(); err != nil {
		t.Fatalf("static build: %v\n%s", err, output)
	}
	home := t.TempDir()
	env := []string{"HOME=" + home, "XDG_CONFIG_HOME=" + home, "XDG_CACHE_HOME=" + home,
		"GLEANIT_HOME=" + filepath.Join(home, "must-not-exist"), "GLEANIT_BOOTSTRAP_ADDR=127.0.0.1:0"}
	ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
	defer cancel()
	cmd := exec.CommandContext(ctx, bin)
	cmd.Env = env
	cmd.Dir = home
	stderr, err := cmd.StderrPipe()
	if err != nil {
		t.Fatal(err)
	}
	if err := cmd.Start(); err != nil {
		t.Fatal(err)
	}
	defer func() {
		if cmd.ProcessState == nil {
			cmd.Process.Kill()
			cmd.Wait()
		}
	}()
	reader := bufio.NewReader(stderr)
	line, err := reader.ReadString('\n')
	if err != nil {
		t.Fatalf("read startup: %v", err)
	}
	var addr string
	if _, err := fmt.Sscanf(line, "gleanit-bootstrap listening on %s", &addr); err != nil {
		t.Fatalf("startup=%q", line)
	}
	healthEnv := append(env[:len(env)-1:len(env)-1], "GLEANIT_BOOTSTRAP_ADDR="+addr)
	health := func(want int) {
		t.Helper()
		probe := exec.CommandContext(ctx, bin, "healthcheck")
		probe.Env = healthEnv
		probe.Dir = home
		output, err := probe.CombinedOutput()
		got := 0
		if err != nil {
			if e, ok := err.(*exec.ExitError); ok {
				got = e.ExitCode()
			} else {
				t.Fatal(err)
			}
		}
		if got != want {
			t.Fatalf("health exit=%d want=%d: %s", got, want, output)
		}
	}
	health(0)
	if err := cmd.Process.Signal(syscall.SIGTERM); err != nil {
		t.Fatal(err)
	}
	if err := cmd.Wait(); err != nil {
		t.Fatalf("SIGTERM: %v", err)
	}
	health(1)
	entries, err := os.ReadDir(home)
	if err != nil || len(entries) != 0 {
		t.Fatalf("bootstrap wrote data: %v %v", entries, err)
	}
	deps := exec.Command("go", "list", "-deps", ".")
	output, err := deps.Output()
	if err != nil {
		t.Fatal(err)
	}
	for _, forbidden := range []string{"internal/auth", "internal/store", "internal/spine", "internal/groupds", "internal/lease", "modernc.org/sqlite", "github.com/jackc"} {
		if strings.Contains(string(output), forbidden) {
			t.Fatalf("bootstrap links forbidden dependency %s", forbidden)
		}
	}
}
