package main

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

// A throwaway key shape, generated here; never a real key.
var testKey = "rel-2027:" + strings.Repeat("A", 43)

func TestKeyGuardEnv(t *testing.T) {
	t.Setenv("DL_AGENT_REQUIRE_KEY_ID", "")
	if err := checkReleaseKeysEnv(testKey); err != nil {
		t.Fatal(err)
	}
	if err := checkReleaseKeysEnv("rel-2026:" + strings.Repeat("A", 43) + "," + testKey); err != nil {
		t.Fatal(err)
	}
	for _, bad := range []string{"", "rel-2026:" + strings.Repeat("A", 43), "junk"} {
		if err := checkReleaseKeysEnv(bad); err == nil {
			t.Fatalf("%q accepted", bad)
		}
	}
}

func TestKeyGuardBin(t *testing.T) {
	d := t.TempDir()
	good, none, old := filepath.Join(d, "good"), filepath.Join(d, "none"), filepath.Join(d, "old")
	os.WriteFile(good, []byte("xx"+testKey+"yy"), 0o644)
	os.WriteFile(none, []byte("nothing"), 0o644)
	os.WriteFile(old, []byte("rel-2026:"+strings.Repeat("A", 43)), 0o644)
	if err := checkReleaseKeysBin([]string{good}); err != nil {
		t.Fatal(err)
	}
	for _, f := range []string{none, old, filepath.Join(d, "missing")} {
		if err := checkReleaseKeysBin([]string{f}); err == nil {
			t.Fatalf("%s accepted", f)
		}
	}
}

func TestWaitBuild(t *testing.T) {
	now := time.Unix(0, 0)
	clock := func() time.Time { return now }
	sleep := func(d time.Duration) { now = now.Add(d) }
	run := func(states []string, staged bool) string {
		i := 0
		return waitBuild(func() string { s := states[min(i, len(states)-1)]; i++; return s }, func() bool { return staged },
			time.Minute, 10*time.Second, clock, sleep)
	}
	if s := run([]string{"started", "destroyed"}, false); s != "destroyed" {
		t.Fatal(s)
	}
	if s := run([]string{"started", "stopped"}, false); s != "stopped" {
		t.Fatal(s)
	}
	if s := run([]string{"started"}, true); s != "done" {
		t.Fatal(s)
	}
	if s := run([]string{"started"}, false); s != "timeout" {
		t.Fatal(s)
	}
}

func TestFlyMachineConfigMasksSecrets(t *testing.T) {
	env := flyEnv{Version: "9.9.9", Ref: strings.Repeat("0", 40), Targets: "windows-x86_64 windows7-x86_64", CFToken: "tok", Password: "pw", Migrate: "1"}
	m, err := flyMachineConfig(env, "sin", "rust:1-bookworm", "performance-8x", 16384, []byte("x"), true)
	if err != nil {
		t.Fatal(err)
	}
	b, _ := jsonIndent(m)
	s := string(b)
	if strings.Contains(s, "tok") || strings.Contains(s, "\"pw\"") || !strings.Contains(s, "\"***\"") {
		t.Fatalf("secrets not masked: %s", s)
	}
	if m.Name != "xbuild-9-9-9-00000000" || m.Config.Guest != (flyGuest{"performance", 8, 16384}) || m.Config.Env.Migrate != "1" {
		t.Fatalf("%+v", m)
	}
	if _, err := flyMachineConfig(env, "sin", "i", "badsize", 1, nil, true); err == nil {
		t.Fatal("bad size accepted")
	}
}

func TestKindSign(t *testing.T) {
	root := t.TempDir()
	t.Setenv("DL_AGENT_DIST", filepath.Join(root, "dist"))
	t.Setenv("REL_TARGETS", "")
	t.Setenv("REL_REQUIRED", "1")
	e := newRelEnv(root)
	if got := strings.Join(e.targets, " "); got != "windows-x86_64 windows7-x86_64" {
		t.Fatalf("default targets (RT-2454): %s", got)
	}
	cases := map[string]struct{ file, prod, sfx, flag string }{
		"payload":  {"dl-agent.exe", "dl-agent", "", ""},
		"launcher": {"dl-agent-launcher.exe", "dl-agent-launcher", "-launcher", "--kind=launcher"},
		"content":  {"content.zip", "dl-agent-content", "-content", "--kind=content"},
	}
	for kind, c := range cases {
		t.Setenv("REL_KIND", kind)
		k, err := newRelKind(e)
		if err != nil {
			t.Fatal(err)
		}
		if k.file("windows-x86_64") != c.file || k.prod != c.prod || k.sfx != c.sfx {
			t.Fatalf("%s: %+v", kind, k)
		}
		if c.flag != "" && k.flags[0] != c.flag || k.flags[len(k.flags)-1] != "--required" {
			t.Fatalf("%s flags %v", kind, k.flags)
		}
		for _, tg := range k.targets {
			p := filepath.Join(e.dist("1.2.3"), tg, k.file(tg))
			os.MkdirAll(filepath.Dir(p), 0o755)
			os.WriteFile(p, []byte("b"), 0o644)
		}
		plan, err := e.planSign(k, "1.2.3")
		if err != nil {
			t.Fatal(err)
		}
		a := signArgs("seed", "rel-2027", "canary", "1.2.3", plan, k.flags)
		if a[10] != "dl-agent" || a[11] != "canary" || a[12] != "1.2.3" || a[len(a)-1] != "--required" {
			t.Fatalf("%s argv %v", kind, a)
		}
	}
	t.Setenv("REL_KIND", "bogus")
	if _, err := newRelKind(e); err == nil {
		t.Fatal("bogus kind accepted")
	}
}

func TestCanaryFloorRefusesBelowMigration(t *testing.T) {
	ms := parseMigrationBuilds("# c\n2.0.4\n\n2.0.5\nbad\n")
	if len(ms) != 2 {
		t.Fatalf("parsed %v", ms)
	}
	err := checkCanaryFloor("2.0.4", ms)
	if err == nil || !strings.Contains(err.Error(), "2.0.4") || !strings.Contains(err.Error(), "2.0.5") {
		t.Fatalf("lower than migration must be refused naming both: %v", err)
	}
	if err := checkCanaryFloor("2.0.10", ms); err != nil {
		t.Fatalf("newer bare payload (numeric compare) must pass: %v", err)
	}
	if err := checkCanaryFloor("2.0.6", ms); err != nil {
		t.Fatal(err)
	}
	if err := checkCanaryFloor("1.0.0", nil); err != nil {
		t.Fatalf("no migration build: %v", err)
	}
}

func TestPromoteRefusesMigrationBuild(t *testing.T) {
	ms := []string{"2.0.5"}
	if err := checkNotMigrationBuild("2.0.5", ms); err == nil || !strings.Contains(err.Error(), "migration build") {
		t.Fatalf("migration build must be refused on stable: %v", err)
	}
	if err := checkNotMigrationBuild("2.0.6", ms); err != nil {
		t.Fatalf("bare payload: %v", err)
	}
	if err := checkNotMigrationBuild("2.0.5", nil); err != nil {
		t.Fatalf("no list: %v", err)
	}
}

func TestCanaryFloorFileErrors(t *testing.T) {
	dir := t.TempDir()
	if err := checkCanaryFloorFile("1.0.0", filepath.Join(dir, "none.txt")); err != nil {
		t.Fatalf("missing file is an empty list: %v", err)
	}
	p := filepath.Join(dir, "m.txt")
	os.WriteFile(p, []byte("2.0.5\n"), 0o644)
	if err := checkCanaryFloorFile("2.0.4", p); err == nil {
		t.Fatal("lower must be refused")
	}
	// a directory is not readable as a file: not NotExist, must fail
	if err := checkCanaryFloorFile("9.0.0", dir); err == nil {
		t.Fatal("unreadable list must fail the command")
	}
}
