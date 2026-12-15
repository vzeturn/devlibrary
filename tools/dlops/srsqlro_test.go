package main

import (
	"strings"
	"testing"
)

func TestMeasureScript(t *testing.T) {
	s, err := measureScript(true, []string{"01/02/2026:01/09/2026"})
	if err != nil || !strings.HasPrefix(s, "MODE=plan\nWINDOWS='01/02/2026:01/09/2026'\n") {
		t.Fatalf("%v %q", err, s[:40])
	}
	if s, _ := measureScript(false, nil); !strings.Contains(s, "WINDOWS='08/24/2026:11/24/2026 11/17/2026:11/24/2026'") {
		t.Fatal("default windows")
	}
	if _, err := measureScript(false, []string{"x; rm -rf /"}); err == nil {
		t.Fatal("bad window accepted")
	}
}
