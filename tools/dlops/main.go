// Command dlops holds the repo's operational tools (RT-3589, replaces scripts/**): one subcommand per old script.
package main

import (
	"errors"
	"fmt"
	"os"
	"os/exec"
	"strings"
)

type exitCode int

func (e exitCode) Error() string { return fmt.Sprintf("exit %d", int(e)) }

// repoRoot is the git top level of the working directory (DLOPS_ROOT overrides it).
func repoRoot() (string, error) {
	if r := os.Getenv("DLOPS_ROOT"); r != "" {
		return r, nil
	}
	out, err := exec.Command("git", "rev-parse", "--show-toplevel").Output()
	if err != nil {
		return "", fmt.Errorf("not inside a git work tree: %w", err)
	}
	return strings.TrimSpace(string(out)), nil
}

func hasFlag(args []string, f string) bool {
	for _, a := range args {
		if a == f {
			return true
		}
	}
	return false
}

func flagValue(args []string, f, def string) string {
	for i, a := range args {
		if a == f && i+1 < len(args) {
			return args[i+1]
		}
		if strings.HasPrefix(a, f+"=") {
			return a[len(f)+1:]
		}
	}
	return def
}

var commands = map[string]func([]string) error{
	"latency":             cmdLatency,
	"agentcfg-e2e":        cmdAgentCfgE2E,
	"oracle-win":          cmdOracleWin,
	"oracle-schema-check": cmdOracleSchemaCheck,
	"ops-registry":        cmdOpsRegistry,
	"perf":                cmdPerf,
	"rel":                 cmdRel,
	"canary":              cmdCanary,
	"warm-setup":          cmdWarmSetup,
	"client-copy":         cmdClientCopy,
	"live-sql":            cmdLiveSQL,
	"live-sql-host":       cmdLiveSQLHost,
	"live-sql-docker":     cmdLiveSQLDocker,
	"fly-build":           cmdFlyBuild,
	"build-dl-agent":      cmdBuildDlAgent,
	"check-release-keys":  cmdCheckReleaseKeys,
	"schema":              cmdSchema,
	"sr-sql-ro":           cmdSrSqlRo,
	"cargo-run":           cmdCargoRun,
	"pda-sync-gate":       cmdGate,
	"twin":                func(a []string) error { return exitCode(runTwin(a)) },
	"vault":               vaultMain}

func main() {
	if len(os.Args) < 2 {
		fmt.Fprintln(os.Stderr, "usage: dlops <command> [args]; commands:", commandNames())
		os.Exit(2)
	}
	fn, ok := commands[os.Args[1]]
	if !ok {
		fmt.Fprintf(os.Stderr, "unknown command %q; commands: %s\n", os.Args[1], commandNames())
		os.Exit(2)
	}
	if err := fn(os.Args[2:]); err != nil {
		var ec exitCode
		if errors.As(err, &ec) {
			os.Exit(int(ec))
		}
		fmt.Fprintln(os.Stderr, "dlops:", err)
		os.Exit(1)
	}
}

func commandNames() string {
	var n []string
	for k := range commands {
		n = append(n, k)
	}
	return strings.Join(n, ", ")
}
