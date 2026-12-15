package main

// Live SQL Server tests of dl-agent-pda-sync on throwaway SQL Server containers (RT-3608, replace
// scripts/pda-sync/live-sql*.sh). The sa password is random and never printed.
//
//	dlops live-sql [tag...]                         two-version run in the xbuild image, logs in target/pda-live/<tag>.log
//	dlops live-sql-host <test>... [-- libtest args]   host toolchain, container on 127.0.0.1 (MSSQL_TAG, PDA_SYNC_TEST_SQL_MODE)
//	dlops live-sql-docker <test>|--lib... [-- args]   tests in a rust container next to the SQL container (RUST_IMAGE, MSSQL_TAG)

import (
	"crypto/rand"
	"encoding/hex"
	"fmt"
	"math/big"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"strings"
	"time"
)

func dockerQ(args ...string) error { return exec.Command("docker", args...).Run() }

func dockerRun(args ...string) error {
	c := exec.Command("docker", args...)
	c.Stdout, c.Stderr = os.Stdout, os.Stderr
	return c.Run()
}

func sqlPassword() string {
	b := make([]byte, 12)
	rand.Read(b)
	return "Pda" + hex.EncodeToString(b) + "!a"
}

// waitSQL waits (180 s) until the container logs that it accepts clients, then 5 s more.
func waitSQL(name string) bool {
	for i := 0; i < 90; i++ {
		out, _ := exec.Command("docker", "logs", name).CombinedOutput()
		if strings.Contains(string(out), "SQL Server is now ready for client connections") {
			time.Sleep(5 * time.Second)
			return true
		}
		time.Sleep(2 * time.Second)
	}
	return false
}

func sqlURL(pw, hostport string) string {
	return "sqlserver://sa:" + url.QueryEscape(pw) + "@" + hostport + "?encrypt=disable"
}

// splitTests turns "<test>... [-- libtest args]" into cargo --test flags and the libtest rest.
func splitTests(args []string, allowLib bool) (tests, rest []string) {
	i := 0
	for ; i < len(args) && args[i] != "--"; i++ {
		if allowLib && args[i] == "--lib" {
			tests = append(tests, "--lib")
		} else {
			tests = append(tests, "--test", args[i])
		}
	}
	if i < len(args) {
		rest = args[i+1:]
	}
	return
}

func cmdLiveSQLHost(args []string) error {
	if len(args) == 0 {
		return fmt.Errorf("usage: live-sql-host <test-binary>... [-- <libtest args>]")
	}
	root, err := repoRoot()
	if err != nil {
		return err
	}
	tests, rest := splitTests(args, false)
	tag := envDef("MSSQL_TAG", "2022-latest")
	name := fmt.Sprintf("dl-sql-host-%d", os.Getpid())
	n, _ := rand.Int(rand.Reader, big.NewInt(20000))
	port := 20000 + n.Int64()
	pw := sqlPassword()
	defer dockerQ("rm", "-f", name)
	if err := dockerQ("run", "-d", "--name", name, "-p", fmt.Sprintf("127.0.0.1:%d:1433", port), "-e", "ACCEPT_EULA=Y", "-e", "MSSQL_SA_PASSWORD="+pw, "mcr.microsoft.com/mssql/server:"+tag); err != nil {
		return fmt.Errorf("docker run: %w", err)
	}
	if !waitSQL(name) {
		return fmt.Errorf("SQL Server %s did not start", tag)
	}
	fmt.Printf("== SQL Server %s on 127.0.0.1:%d; tests: %s\n", tag, port, strings.Join(tests, " "))
	a := []string{"test", "-p", "dl-agent-pda-sync"}
	if os.Getenv("PDA_SYNC_TEST_SQL_MODE") != "" {
		a = append(a, "--features", "test-sql-mode")
	}
	a = append(append(a, tests...), "--no-fail-fast", "--", "--test-threads=1")
	a = append(a, rest...)
	c := exec.Command("cargo", a...)
	c.Dir, c.Stdout, c.Stderr = root, os.Stdout, os.Stderr
	// RT-3190: a non-login shell (heavy.sh job) has no ~/.cargo/bin on PATH.
	home, _ := os.UserHomeDir()
	c.Env = append(os.Environ(), "PATH="+os.Getenv("PATH")+":"+filepath.Join(home, ".cargo/bin"), "PDA_SYNC_TEST_SQL="+sqlURL(pw, fmt.Sprintf("127.0.0.1:%d", port)))
	return exitFrom(c.Run())
}

// exitFrom keeps the exit code of a child (cargo test) as the command's exit code.
func exitFrom(err error) error {
	if ee, ok := err.(*exec.ExitError); ok {
		return exitCode(ee.ExitCode())
	}
	return err
}

func cmdLiveSQLDocker(args []string) error {
	if len(args) == 0 {
		return fmt.Errorf("usage: live-sql-docker <test-binary>|--lib ... [-- <libtest args>]")
	}
	root, err := repoRoot()
	if err != nil {
		return err
	}
	tests, rest := splitTests(args, true)
	net, sql := fmt.Sprintf("dl-pda-net-%d", os.Getpid()), fmt.Sprintf("dl-pda-sql-%d", os.Getpid())
	cleanup := func() { dockerQ("rm", "-f", sql); dockerQ("network", "rm", net) }
	defer cleanup()
	pw := sqlPassword()
	if err := dockerQ("network", "create", net); err != nil {
		return err
	}
	if err := dockerQ("run", "-d", "--name", sql, "--network", net, "--platform", "linux/amd64", "-e", "ACCEPT_EULA=Y", "-e", "MSSQL_SA_PASSWORD="+pw, "mcr.microsoft.com/mssql/server:"+envDef("MSSQL_TAG", "2022-latest")); err != nil {
		return err
	}
	if !waitSQL(sql) {
		return fmt.Errorf("SQL Server did not start")
	}
	a := []string{"run", "--rm", "--network", net, "-v", root + ":/w", "-w", "/w", "-v", "dl-pda-parity-target:/w/target", "-v", "dl-pda-parity-cargo:/usr/local/cargo/registry",
		"-e", "PDA_SYNC_TEST_SQL_REQUIRED=1", "-e", "PDA_SYNC_TEST_SQL=" + sqlURL(pw, sql+":1433"),
		envDef("RUST_IMAGE", "rust:1-bookworm"), "cargo", "test", "-p", "dl-agent-pda-sync"}
	a = append(append(a, tests...), "--no-fail-fast", "--", "--test-threads=1")
	return exitFrom(dockerRun(append(a, rest...)...))
}

var liveSummary = regexp.MustCompile("^test result|panicked|skipped|SQL Server [0-9]+:")

func cmdLiveSQL(args []string) error {
	root, err := repoRoot()
	if err != nil {
		return err
	}
	const net, sql, runner, vol = "dl-pda-net", "dl-sql-pda", "dl-pda-test", "dl-pda-target"
	image := envDef("XBUILD_IMAGE", "dl-agent-xbuild:local")
	tags := args
	if len(tags) == 0 {
		tags = []string{"2022-latest", "2017-latest"}
	}
	logs := filepath.Join(root, "target/pda-live")
	if err := os.MkdirAll(logs, 0o755); err != nil {
		return err
	}
	cleanup := func() { dockerQ("rm", "-f", runner, sql); dockerQ("network", "rm", net); dockerQ("volume", "rm", vol) }
	defer cleanup()
	cleanup()
	if err := dockerQ("network", "create", net); err != nil {
		return err
	}
	if err := dockerQ("volume", "create", vol); err != nil {
		return err
	}
	final := 0
	for _, tag := range tags {
		pw, logf := sqlPassword(), filepath.Join(logs, tag+".log")
		dockerQ("rm", "-f", sql)
		if err := dockerQ("run", "-d", "--name", sql, "--network", net, "--platform", "linux/amd64", "-e", "ACCEPT_EULA=Y", "-e", "MSSQL_SA_PASSWORD="+pw, "mcr.microsoft.com/mssql/server:"+tag); err != nil {
			return err
		}
		if !waitSQL(sql) {
			fmt.Fprintf(os.Stderr, "== %s: SQL Server did not start\n", tag)
			final = 2
			continue
		}
		c := exec.Command("docker", "run", "--rm", "--name", runner, "--network", net, "-v", root+":/src", "-v", vol+":/target", "-e", "CARGO_TARGET_DIR=/target", "-w", "/src",
			"-e", "PDA_SYNC_TEST_SQL="+sqlURL(pw, sql+":1433"), image, "cargo", "test", "--offline", "-p", "dl-agent-pda-sync",
			"--test", "live_smile_pos", "--test", "bootstrap_sql_live", "--test", "capture_runner_sql", "--test", "commands_sql", "--test", "staff_sql", "--test", "verify_live",
			"--test", "live_orders", "--test", "live_orders_combo", "--test", "live_orders_tables", "--test", "capture_open_two_phase_sql", "--test", "change_tracking_live",
			"--no-fail-fast", "--", "--test-threads=1", "--nocapture")
		out, err := c.CombinedOutput()
		os.WriteFile(logf, out, 0o644)
		rc := 0
		if ee, ok := err.(*exec.ExitError); ok {
			rc = ee.ExitCode()
		} else if err != nil {
			return err
		}
		for _, l := range strings.Split(string(out), "\n") {
			if liveSummary.MatchString(l) {
				fmt.Println(l)
			}
		}
		fmt.Printf("== %s: exit %d (log %s)\n", tag, rc, logf)
		if rc != 0 {
			final = rc
		}
		dockerQ("rm", "-f", sql)
	}
	if final != 0 {
		return exitCode(final)
	}
	return nil
}
