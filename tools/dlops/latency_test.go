package main

import "testing"

func TestTotpRFC6238(t *testing.T) {
	// seed "12345678901234567890" in base32, T = 59 s -> 94287082 (last 6 digits 287082)
	got, err := totp("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ", 59_000)
	if err != nil || got != "287082" {
		t.Fatalf("got %q %v", got, err)
	}
	if _, err := totp("1!", 0); err == nil {
		t.Fatal("expected base32 error")
	}
}

func TestPercentileNearestRank(t *testing.T) {
	s := make([]float64, 100)
	for i := range s {
		s[i] = float64(i + 1)
	}
	for p, want := range map[float64]float64{50: 50, 95: 95, 99: 99} {
		if got, _ := percentile(s, p); got != want {
			t.Fatalf("p%v=%v want %v", p, got, want)
		}
	}
	if _, ok := percentile(nil, 50); ok {
		t.Fatal("empty must be null")
	}
}

func TestSummarizeRounds(t *testing.T) {
	s := summarize([]float64{1.04, 2.06})
	if s.N != 2 || *s.P50 != 1 || *s.P95 != 2.1 || *s.P99 != 2.1 {
		t.Fatalf("%+v %v %v %v", s, *s.P50, *s.P95, *s.P99)
	}
}
