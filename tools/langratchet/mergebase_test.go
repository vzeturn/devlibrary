package main

import "testing"

func TestDecide(t *testing.T) {
	cases := []struct {
		name     string
		ref, cur float64
		fail     bool
	}{
		{"equal", 96.1247, 96.1247, false},
		{"within tolerance", 96.1254, 96.1247, false},
		{"lower beyond tolerance", 96.20, 96.10, true},
		{"raised", 96.10, 96.50, false},
		{"clean main below frozen json", 96.1247, 96.1247, false},
	}
	for _, c := range cases {
		if err := decide(c.ref, c.cur); (err != nil) != c.fail {
			t.Errorf("%s: err=%v fail=%v", c.name, err, c.fail)
		}
	}
}

func TestMergeBaseMissingOrigin(t *testing.T) {
	if _, err := mergeBaseSha(t.TempDir()); err == nil {
		t.Fatal("expected error outside a repo / without origin/main")
	}
}
