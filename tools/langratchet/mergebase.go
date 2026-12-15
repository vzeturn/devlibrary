package main

import (
	"encoding/json"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
)

// tolerance is the allowed drop in percentage points (rounding noise between trees).
const tolerance = 0.01

// decide compares the branch share with the reference share.
func decide(ref, cur float64) error {
	if cur < ref-tolerance {
		return fmt.Errorf("Rust/Go share fell from %.4f%% to %.4f%% (tolerance %.2f pp): port instead of adding foreign code (ADR 0018)", ref, cur, tolerance)
	}
	return nil
}

// cleanEnv drops hook-injected GIT_* location vars so git resolves from the cwd.
func cleanEnv() []string {
	var env []string
	for _, e := range os.Environ() {
		if strings.HasPrefix(e, "GIT_DIR=") || strings.HasPrefix(e, "GIT_WORK_TREE=") || strings.HasPrefix(e, "GIT_INDEX_FILE=") {
			continue
		}
		env = append(env, e)
	}
	return env
}

func git(root string, args ...string) (string, error) {
	cmd := exec.Command("git", args...)
	cmd.Dir = root
	cmd.Env = cleanEnv()
	out, err := cmd.Output()
	return strings.TrimSpace(string(out)), err
}

// mergeBaseSha returns the merge-base of HEAD and origin/main.
func mergeBaseSha(root string) (string, error) {
	return git(root, "merge-base", "HEAD", "origin/main")
}

// measureCommit measures the tree of sha (cached by sha under the git common dir).
func measureCommit(root, sha string) (*result, error) {
	var cacheFile string
	if d, err := git(root, "rev-parse", "--git-common-dir"); err == nil && d != "" {
		if !filepath.IsAbs(d) {
			d = filepath.Join(root, d)
		}
		cacheFile = filepath.Join(d, "langratchet-cache", sha+".json")
		if b, err := os.ReadFile(cacheFile); err == nil {
			var r result
			if json.Unmarshal(b, &r) == nil {
				return &r, nil
			}
		}
	}
	tmp, err := os.MkdirTemp("", "langratchet-")
	if err != nil {
		return nil, err
	}
	defer os.RemoveAll(tmp)
	arch := exec.Command("git", "archive", sha)
	arch.Dir = root
	arch.Env = cleanEnv()
	tar := exec.Command("tar", "-x", "-C", tmp)
	pipe, err := arch.StdoutPipe()
	if err != nil {
		return nil, err
	}
	tar.Stdin = pipe
	if err := tar.Start(); err != nil {
		return nil, err
	}
	if err := arch.Run(); err != nil {
		return nil, fmt.Errorf("git archive %s: %w", sha, err)
	}
	if err := tar.Wait(); err != nil {
		return nil, fmt.Errorf("tar: %w", err)
	}
	r, err := measure(tmp, false)
	if err != nil {
		return nil, err
	}
	if cacheFile != "" {
		if os.MkdirAll(filepath.Dir(cacheFile), 0o755) == nil {
			b, _ := json.Marshal(r)
			_ = os.WriteFile(cacheFile, b, 0o644)
		}
	}
	return r, nil
}

// reference returns the share to compare against: merge-base measurement, or the
// frozen json (with a warning) when origin/main is unavailable.
func reference(root string) (pct float64, label string, err error) {
	if sha, mbErr := mergeBaseSha(root); mbErr == nil && sha != "" {
		if r, mErr := measureCommit(root, sha); mErr == nil {
			return r.Pct, "merge-base " + sha[:8], nil
		} else {
			fmt.Fprintln(os.Stderr, "langratchet: warning: merge-base measure failed:", mErr)
		}
	} else {
		fmt.Fprintln(os.Stderr, "langratchet: warning: no origin/main merge-base; falling back to", baselineFile)
	}
	raw, err := os.ReadFile(filepath.Join(root, baselineFile))
	if err != nil {
		return 0, "", err
	}
	var base result
	if err := json.Unmarshal(raw, &base); err != nil {
		return 0, "", fmt.Errorf("%s: %w", baselineFile, err)
	}
	return base.Pct, baselineFile, nil
}
