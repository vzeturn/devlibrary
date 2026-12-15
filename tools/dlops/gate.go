package main

// pda-sync-gate: local merge gate of dl-agent-pda-sync (RT-2195). GitHub Actions does not run for
// this repo, so run it before a merge. A change that can alter the POS SQL runs the POS WIN parity
// replay on a throwaway SQL Server.
//
//	dlops pda-sync-gate [base-ref]     # default origin/main
//
// Exit: 0 passed or not needed (said so), non-zero failed. PDA_GATE_LIVE_CMD overrides the replay (tests).

import (
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"strings"
)

var gateFilter = regexp.MustCompile(`^(crates/dl-agent-pda-sync/(src/commands/|assets/sql/|scenarios/|testdata/sql/|tests/parity_|tests/live_support/)|tools/dlops/livesql\.go|crates/dl-parity-oracle/|crates/dl-tds/|tools/dlops/gate\.go|\.github/workflows/parity-oracle\.yml)`)

func gitOut(dir string, args ...string) (string, error) {
	c := exec.Command("git", args...)
	c.Dir = dir
	out, err := c.Output()
	return string(out), err
}

func cmdGate(args []string) error {
	root, err := repoRoot()
	if err != nil {
		return err
	}
	base := "origin/main"
	if len(args) > 0 {
		base = args[0]
	}
	mb, err := gitOut(root, "merge-base", base, "HEAD")
	if err != nil {
		return fmt.Errorf("merge-base %s: %w", base, err)
	}
	diff, err := gitOut(root, "diff", "--name-only", strings.TrimSpace(mb))
	if err != nil {
		return err
	}
	untracked, err := gitOut(root, "ls-files", "--others", "--exclude-standard")
	if err != nil {
		return err
	}
	hit := false
	for _, l := range strings.Split(diff+untracked, "\n") {
		if gateFilter.MatchString(l) {
			hit = true
			break
		}
	}
	if !hit {
		fmt.Printf("pda-sync gate: no pda-sync SQL change since %s; the live POS WIN replay did not run\n", base)
		return nil
	}
	fmt.Printf("pda-sync gate: pda-sync SQL changed since %s; running the POS WIN parity replay\n", base)
	os.Setenv("PDA_SYNC_TEST_SQL_REQUIRED", "1")
	var c *exec.Cmd
	if live := os.Getenv("PDA_GATE_LIVE_CMD"); live != "" {
		c = exec.Command("bash", "-c", live)
	} else {
		self, err := os.Executable()
		if err != nil {
			return err
		}
		run := []string{self, "live-sql-host", "parity_replay_live", "parity_oracle_live"}
		heavy := filepath.Join(os.Getenv("HOME"), ".claude/scripts/heavy.sh")
		if st, err := os.Stat(heavy); err == nil && st.Mode()&0o111 != 0 {
			run = append([]string{heavy}, run...)
		}
		c = exec.Command(run[0], run[1:]...)
	}
	c.Dir = root
	c.Stdin, c.Stdout, c.Stderr = os.Stdin, os.Stdout, os.Stderr
	if err := c.Run(); err != nil {
		if ee, ok := err.(*exec.ExitError); ok {
			return exitCode(ee.ExitCode())
		}
		return err
	}
	return nil
}
