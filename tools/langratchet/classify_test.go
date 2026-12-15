package main

import (
	"testing"
)

func TestRepoRootEnv(t *testing.T) {
	t.Setenv("LANGRATCHET_ROOT", "/some/root")
	got, err := repoRoot()
	if err != nil || got != "/some/root" {
		t.Fatalf("got %q %v", got, err)
	}
}

func TestIsForeignCode(t *testing.T) {
	for p, want := range map[string]bool{
		"a/b.py": true, "x.TS": true, "s.sh": true, "r.ps1": true, "a.mjs": true,
		"a.rs": false, "b.go": false, "c.md": false, "d.json": false, "e.sql": false,
	} {
		if got := isForeignCode(p); got != want {
			t.Errorf("%s: got %v want %v", p, got, want)
		}
	}
}

func TestAllowAndViolations(t *testing.T) {
	allow, errs := parseAllow("# c\n**/testdata/**  # ADR 0018 oracle\nservices/agent-hub/*.ts # ADR 0018 step 1\nbad/** \n")
	if len(errs) != 1 {
		t.Fatalf("want 1 error for line without ADR, got %v", errs)
	}
	ns := "A\tservices/x/foo.py\n" +
		"A\tservices/x/main.rs\n" +
		"M\tservices/x/old.py\n" +
		"A\tcrates/a/testdata/gen.py\n" +
		"A\tservices/agent-hub/a.ts\n" +
		"A\tservices/agent-hub/sub/a.ts\n" +
		"R100\told.py\tnew.py\n"
	got := violations(ns, allow)
	want := []string{"services/x/foo.py", "services/agent-hub/sub/a.ts"}
	if len(got) != len(want) {
		t.Fatalf("got %v want %v", got, want)
	}
	for i := range want {
		if got[i] != want[i] {
			t.Errorf("got %v want %v", got, want)
		}
	}
}

func TestSummarize(t *testing.T) {
	r := summarize([]sccLang{{Name: "Rust", Code: 90}, {Name: "Go", Code: 5}, {Name: "Python", Code: 5}, {Name: "JSON", Code: 999}}, false)
	if r.Total != 100 || r.Pct != 95 || r.Other != 5 {
		t.Errorf("%+v", r)
	}
}
