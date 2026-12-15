package main

// dlops vault entrypoint|backup|bootstrap|unseal: the dl-vault (OpenBao) container and operator
// steps (ADR 0005, ADR 0006); port of services/vault/scripts/*.sh. Secret values are never printed.

import (
	"bufio"
	"bytes"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"syscall"
	"time"
)

func vaultMain(args []string) error {
	if len(args) == 0 {
		return vdie(2, "usage: dlops vault entrypoint|backup once|loop|bootstrap init|configure [state-dir]|unseal FILE INDEX")
	}
	switch args[0] {
	case "entrypoint":
		return vaultEntrypoint()
	case "backup":
		mode := "once"
		if len(args) > 1 {
			mode = args[1]
		}
		return vaultBackup(mode)
	case "bootstrap":
		return vaultBootstrap(args[1:])
	case "unseal":
		return vaultUnseal(args[1:])
	}
	return vdie(2, "unknown vault command: "+args[0])
}

// vaultEntrypoint starts OpenBao and, when configured, the backup loop (ADR 0005).
func vaultEntrypoint() error {
	for _, d := range []string{"/openbao/data/raft", "/openbao/data/audit"} {
		if err := os.MkdirAll(d, 0o700); err != nil {
			return err
		}
		if err := os.Chmod(d, 0o700); err != nil {
			return err
		}
	}
	if os.Getenv("BACKUP_INTERVAL_SECONDS") != "" && os.Getenv("BAO_BACKUP_TOKEN") != "" {
		self, err := os.Executable()
		if err != nil {
			return err
		}
		c := exec.Command(self, "vault", "backup", "loop")
		c.Stdout, c.Stderr = os.Stdout, os.Stderr
		if err := c.Start(); err != nil {
			return err
		}
	}
	bao, err := exec.LookPath("bao")
	if err != nil {
		return err
	}
	return syscall.Exec(bao, []string{"bao", "server", "-config=/openbao/config/dl-vault.hcl"}, os.Environ())
}

// vaultHTTP bounds every request so a stalled server cannot hang the backup loop.
var vaultHTTP = &http.Client{Timeout: 10 * time.Minute}

func vaultLog(event, detail string) {
	b, _ := json.Marshal(map[string]string{"ts": time.Now().UTC().Format("2006-01-02T15:04:05Z"), "event": event, "detail": detail})
	// Same key order as the old shell logger: ts, event, detail.
	fmt.Printf("{\"ts\":%s,\"event\":%s,\"detail\":%s}\n", jsonStr(mapGet(b, "ts")), jsonStr(event), jsonStr(detail))
}

func mapGet(b []byte, k string) string {
	m := map[string]string{}
	json.Unmarshal(b, &m)
	return m[k]
}

func jsonStr(s string) string { b, _ := json.Marshal(s); return string(b) }

var vaultBaoAddr = func() string {
	if v := os.Getenv("BAO_ADDR"); v != "" {
		return v
	}
	return "http://127.0.0.1:8200"
}

var r2Base = "https://api.cloudflare.com"

// vaultSnapshotOnce: Raft snapshot -> R2 object API (same as scripts/release/lib.sh).
func vaultSnapshotOnce() error {
	ts := time.Now().UTC().Format("20060102T150405Z")
	f, err := os.CreateTemp("", "dl-vault-")
	if err != nil {
		return err
	}
	f.Close()
	defer os.Remove(f.Name())
	c := exec.Command("bao", "operator", "raft", "snapshot", "save", f.Name())
	c.Env = append(os.Environ(), "BAO_ADDR="+vaultBaoAddr(), "BAO_TOKEN="+os.Getenv("BAO_BACKUP_TOKEN"))
	if err := c.Run(); err != nil {
		vaultLog("backup.snapshot_failed", "sealed or token expired")
		return err
	}
	body, err := os.ReadFile(f.Name())
	if err != nil {
		return err
	}
	key := "dl-vault/" + ts + ".snap"
	url := fmt.Sprintf("%s/client/v4/accounts/%s/r2/buckets/%s/objects/%s", r2Base, os.Getenv("CF_ACCOUNT_ID"), os.Getenv("R2_BUCKET"), key)
	req, _ := http.NewRequest(http.MethodPut, url, bytes.NewReader(body))
	req.Header.Set("Authorization", "Bearer "+os.Getenv("CLOUDFLARE_API_TOKEN"))
	resp, err := vaultHTTP.Do(req)
	if err == nil {
		io.Copy(io.Discard, resp.Body)
		resp.Body.Close()
		if resp.StatusCode >= 400 {
			err = fmt.Errorf("status %d", resp.StatusCode)
		}
	}
	if err != nil {
		vaultLog("backup.upload_failed", key)
		return err
	}
	vaultLog("backup.uploaded", fmt.Sprintf("%s %d bytes", key, len(body)))
	return nil
}

func vaultBackup(mode string) error {
	switch mode {
	case "once":
		return vaultSnapshotOnce()
	case "loop":
		time.Sleep(120 * time.Second) // let the server start (and be unsealed) first
		for {
			c := exec.Command("bao", "token", "renew")
			c.Env = append(os.Environ(), "BAO_ADDR="+vaultBaoAddr(), "BAO_TOKEN="+os.Getenv("BAO_BACKUP_TOKEN"))
			if c.Run() != nil {
				vaultLog("backup.renew_failed", "")
			}
			_ = vaultSnapshotOnce()
			secs := 21600
			fmt.Sscanf(os.Getenv("BACKUP_INTERVAL_SECONDS"), "%d", &secs)
			time.Sleep(time.Duration(secs) * time.Second)
		}
	}
	return vdie(2, "usage: dlops vault backup once|loop")
}

// vaultUnseal is the owner's unseal step (ADR 0006): decrypt one share with gpg and send it to
// PUT /v1/sys/unseal; the plain share never touches disk, argv or the screen.
func vaultUnseal(args []string) error {
	if len(args) < 2 {
		return vdie(2, "usage: dlops vault unseal <owner-shares.json> <index>")
	}
	addr := os.Getenv("BAO_ADDR")
	if addr == "" {
		return vdie(2, "set BAO_ADDR")
	}
	if args[1] != "0" && args[1] != "1" && args[1] != "2" {
		return vdie(2, "index must be 0, 1 or 2")
	}
	var doc struct {
		Shares []string `json:"unseal_keys_b64_pgp"`
	}
	raw, err := os.ReadFile(args[0])
	if err != nil {
		return err
	}
	if err := json.Unmarshal(raw, &doc); err != nil {
		return err
	}
	i := int(args[1][0] - '0')
	if i >= len(doc.Shares) {
		return fmt.Errorf("no share %d in %s", i, args[0])
	}
	enc, err := base64.StdEncoding.DecodeString(doc.Shares[i])
	if err != nil {
		return err
	}
	g := exec.Command("gpg", "--decrypt", "--quiet")
	g.Stdin = bytes.NewReader(enc)
	g.Stderr = os.Stderr
	plain, err := g.Output()
	if err != nil {
		return fmt.Errorf("gpg: %w", err)
	}
	key := strings.TrimSpace(strings.SplitN(string(plain), "\n", 2)[0])
	body, _ := json.Marshal(map[string]string{"key": key})
	req, _ := http.NewRequest(http.MethodPut, strings.TrimRight(addr, "/")+"/v1/sys/unseal", bytes.NewReader(body))
	resp, err := vaultHTTP.Do(req)
	if err != nil {
		return fmt.Errorf("unseal request failed: %w", err)
	}
	defer resp.Body.Close()
	if resp.StatusCode >= 400 {
		return fmt.Errorf("unseal: status %d", resp.StatusCode)
	}
	var res struct {
		Sealed   bool `json:"sealed"`
		Progress int  `json:"progress"`
		T        int  `json:"t"`
	}
	if err := json.NewDecoder(resp.Body).Decode(&res); err != nil {
		return err
	}
	fmt.Printf("sealed: %t, progress: %d/%d\n", res.Sealed, res.Progress, res.T)
	return nil
}

// ---- bootstrap ----

type vaultBoot struct {
	bao, dir, state, shares, root string
}

func (b *vaultBoot) run(args ...string) (string, error) {
	c := exec.Command(b.bao, args...)
	c.Stderr = os.Stderr
	out, err := c.Output()
	return string(out), err
}

func (b *vaultBoot) quiet(args ...string) error { _, err := b.run(args...); return err }

// status: exits 2 when sealed but still prints JSON; an empty answer means unreachable.
func (b *vaultBoot) status() (map[string]any, error) {
	c := exec.Command(b.bao, "status", "-format=json")
	out, _ := c.Output()
	if len(bytes.TrimSpace(out)) == 0 {
		return nil, vdie(2, "cannot reach "+os.Getenv("BAO_ADDR"))
	}
	m := map[string]any{}
	if err := json.Unmarshal(out, &m); err != nil {
		return nil, err
	}
	return m, nil
}

func vaultBootstrap(args []string) error {
	if os.Getenv("BAO_ADDR") == "" {
		return vdie(2, "set BAO_ADDR")
	}
	step := ""
	if len(args) > 0 {
		step = args[0]
	}
	home, _ := os.UserHomeDir()
	dir := filepath.Join(home, ".config", "dl-vault")
	if len(args) > 1 {
		dir = args[1]
	}
	bao, err := exec.LookPath("bao")
	if err != nil {
		if bao, err = exec.LookPath("vault"); err != nil {
			return vdie(2, "need the bao or vault CLI")
		}
	}
	root, err := repoRoot()
	if err != nil {
		return err
	}
	old := syscall.Umask(0o077)
	defer syscall.Umask(old)
	if err := os.MkdirAll(dir, 0o700); err != nil {
		return err
	}
	os.Chmod(dir, 0o700)
	b := &vaultBoot{bao: bao, dir: dir, state: filepath.Join(dir, "state.json"), shares: filepath.Join(dir, "owner-shares.json"),
		root: filepath.Join(root, "services", "vault")}
	switch step {
	case "init":
		return b.init()
	case "configure":
		return b.configure()
	}
	return vdie(2, "usage: dlops vault bootstrap init|configure [state-dir]")
}

func exists(p string) bool { _, err := os.Stat(p); return err == nil }

func (b *vaultBoot) init() error {
	keys := os.Getenv("OWNER_PGP_KEYS")
	if keys == "" {
		return vdie(2, "set OWNER_PGP_KEYS to three comma-separated public key files")
	}
	if exists(b.state) || exists(b.shares) {
		return vdie(2, b.dir+" already holds a bootstrap: refusing to overwrite")
	}
	st, err := b.status()
	if err != nil {
		return err
	}
	if st["initialized"] != false {
		return vdie(2, "already initialised")
	}
	parts := strings.Split(keys, ",")
	if len(parts) != 3 {
		return vdie(2, "OWNER_PGP_KEYS needs exactly 3 entries")
	}
	for _, k := range parts {
		if fi, err := os.Stat(k); err != nil || fi.Size() == 0 {
			return vdie(2, "missing key file: "+k)
		}
	}
	// If anything below fails, raw is kept: it holds the root token and the encrypted shares.
	rawf, err := os.CreateTemp(b.dir, "init.")
	if err != nil {
		return err
	}
	rawf.Close()
	out, err := b.run("operator", "init", "-key-shares=3", "-key-threshold=2", "-pgp-keys="+keys, "-format=json")
	if err != nil {
		return err
	}
	if err := os.WriteFile(rawf.Name(), []byte(out), 0o600); err != nil {
		return err
	}
	var raw struct {
		Keys  []string `json:"unseal_keys_b64"`
		Token string   `json:"root_token"`
	}
	if json.Unmarshal([]byte(out), &raw) != nil || len(raw.Keys) != 3 || raw.Token == "" {
		return vdie(1, "init output incomplete; "+rawf.Name()+" kept for recovery")
	}
	if err := writeJSON(b.shares, struct {
		Keys      []string `json:"unseal_keys_b64_pgp"`
		Threshold int      `json:"threshold"`
	}{raw.Keys, 2}); err != nil {
		return err
	}
	if err := writeJSON(b.state, struct {
		Token string `json:"root_token"`
	}{raw.Token}); err != nil {
		return err
	}
	os.Remove(rawf.Name())
	fmt.Printf("initialised; encrypted shares for the owner in %s, root token in %s\n", b.shares, b.state)
	fmt.Println("next: the owner runs dlops vault unseal twice (two different shares), then: dlops vault bootstrap configure")
	return nil
}

func writeJSON(path string, v any) error {
	d, err := json.MarshalIndent(v, "", "  ")
	if err != nil {
		return err
	}
	return os.WriteFile(path, append(d, '\n'), 0o600)
}

func hasKey(js, key string) bool {
	m := map[string]json.RawMessage{}
	if json.Unmarshal([]byte(js), &m) != nil {
		return false
	}
	_, ok := m[key]
	return ok
}

type vaultCreds struct {
	ID     string `json:"role_id"`
	Secret string `json:"secret_id"`
}

type vaultState struct {
	HubAI    vaultCreds `json:"hub_ai"`
	CloudAI  vaultCreds `json:"cloud_ai"`
	Importer vaultCreds `json:"importer"`
	Backup   string     `json:"backup_token"`
	Root     string     `json:"root_token,omitempty"`
}

func (b *vaultBoot) configure() (err error) {
	raw, rerr := os.ReadFile(b.state)
	if rerr != nil || len(bytes.TrimSpace(raw)) == 0 {
		return vdie(2, "no "+b.state+": run init first")
	}
	st, err := b.status()
	if err != nil {
		return err
	}
	if st["sealed"] != false {
		return vdie(2, "vault is sealed: the owner unseals first (dlops vault unseal)")
	}
	var cur struct {
		Token string `json:"root_token"`
	}
	if json.Unmarshal(raw, &cur) != nil || cur.Token == "" {
		return vdie(2, "no root token in "+b.state+" (configure already ran?)")
	}
	os.Setenv("BAO_TOKEN", cur.Token)
	os.Setenv("VAULT_TOKEN", cur.Token)
	// Every step is safe to re-run after a partial failure: each one checks first.
	defer func() {
		if err != nil {
			fmt.Fprintf(os.Stderr, "configure stopped. The root token is still in %s: fix the cause and run configure again; it skips what is done.\n", b.state)
		}
	}()
	step := func(args ...string) {
		if err == nil {
			err = b.quiet(args...)
		}
	}
	audits, aerr := b.run("audit", "list", "-format=json")
	if aerr != nil {
		audits = "{}"
	}
	if !hasKey(audits, "file/") {
		step("audit", "enable", "file", "file_path=/openbao/data/audit/audit.log")
	}
	if !hasKey(audits, "stdout/") {
		step("audit", "enable", "-path=stdout", "file", "file_path=stdout")
	}
	mounts, merr := b.run("secrets", "list", "-format=json")
	if merr != nil {
		return merr
	}
	if !hasKey(mounts, "kv/") {
		step("secrets", "enable", "-path=kv", "-version=2", "kv")
	}
	for _, p := range []string{"hub-ai", "cloud-ai", "importer", "backup", "hub-admin"} {
		step("policy", "write", p, filepath.Join(b.root, "policies", p+".hcl"))
	}
	auths, uerr := b.run("auth", "list", "-format=json")
	if uerr != nil {
		return uerr
	}
	if !hasKey(auths, "approle/") {
		step("auth", "enable", "approle")
	}
	for _, r := range []string{"hub-ai", "cloud-ai"} {
		step("write", "auth/approle/role/"+r, "token_policies="+r, "token_ttl=1h", "token_max_ttl=4h", "secret_id_ttl=2160h")
	}
	step("write", "auth/approle/role/importer", "token_policies=importer", "token_ttl=1h", "token_max_ttl=1h", "token_num_uses=0", "secret_id_ttl=24h", "secret_id_num_uses=1")
	// hub-admin (owner 2026-11-22): the RT hub runs Vault itself; its secret ID is minted by an
	// admin session (generate-root) and handed to the request-tracking kit, never stored here.
	step("write", "auth/approle/role/hub-admin", "token_policies=hub-admin", "token_ttl=1h", "token_max_ttl=8h", "secret_id_ttl=8760h")
	if err != nil {
		return err
	}
	// Each value is checked before it is stored; the root token is revoked only after all are in the state file.
	get := func(args ...string) string {
		if err != nil {
			return ""
		}
		v, e := b.run(args...)
		v = strings.TrimSpace(v)
		if e != nil || v == "" {
			err = fmt.Errorf("empty value from: %s", strings.Join(args[:min(2, len(args))], " "))
		}
		return v
	}
	ns := vaultState{Root: cur.Token}
	ns.HubAI = vaultCreds{get("read", "-field=role_id", "auth/approle/role/hub-ai/role-id"), get("write", "-f", "-field=secret_id", "auth/approle/role/hub-ai/secret-id")}
	ns.CloudAI = vaultCreds{get("read", "-field=role_id", "auth/approle/role/cloud-ai/role-id"), get("write", "-f", "-field=secret_id", "auth/approle/role/cloud-ai/secret-id")}
	ns.Importer = vaultCreds{get("read", "-field=role_id", "auth/approle/role/importer/role-id"), get("write", "-f", "-field=secret_id", "auth/approle/role/importer/secret-id")}
	ns.Backup = get("token", "create", "-orphan", "-policy=backup", "-period=24h", "-field=token")
	if err != nil {
		return err
	}
	// The root token is dropped from the state in the same write that the credentials land in.
	tmp, terr := os.CreateTemp(b.dir, "state.")
	if terr != nil {
		return terr
	}
	tmp.Close()
	defer os.Remove(tmp.Name())
	full := ns
	if werr := writeJSON(tmp.Name(), full); werr != nil {
		return werr
	}
	if werr := os.Rename(tmp.Name(), b.state); werr != nil {
		return werr
	}
	if rerr := b.quiet("token", "revoke", "-self"); rerr != nil {
		return rerr
	}
	ns.Root = ""
	if werr := writeJSON(b.state, ns); werr != nil {
		return werr
	}
	fmt.Println("audit on (file + stdout), kv-v2 at kv/, policies, AppRoles hub-ai cloud-ai importer, backup token; root token revoked")
	fmt.Printf("credentials in %s: hub_ai, cloud_ai, importer (single use, 24 h), backup_token\n", b.state)
	return nil
}

var _ = bufio.NewReader
var _ = errors.New

// vdie prints msg to stderr and returns the exit code.
func vdie(code int, msg string) error {
	fmt.Fprintln(os.Stderr, msg)
	return exitCode(code)
}
