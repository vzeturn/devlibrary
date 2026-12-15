package config

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestLayers(t *testing.T) {
	c := New()
	c.SetDefault("rt.timeout_secs", "25")
	c.SetDefault("rt.url", "http://default")
	if err := c.LoadJSON([]byte(`{"rt":{"url":"http://file","n":3,"on":true,"skip":null,"l":[1,2]}}`)); err != nil {
		t.Fatal(err)
	}
	c.LoadEnvFrom("APP_", []string{"APP_RT__URL=http://env", "OTHER=x"})
	if v, _ := c.Get("rt.url"); v != "http://env" {
		t.Fatalf("url %q", v)
	}
	if n, ok, err := c.Uint("rt.n"); n != 3 || !ok || err != nil {
		t.Fatal(n, ok, err)
	}
	if v, _ := c.Get("rt.l"); v != "[1,2]" {
		t.Fatalf("l %q", v)
	}
	if _, ok := c.Get("rt.skip"); ok {
		t.Fatal("null kept")
	}
	if c.GetOr("rt.timeout_secs", "") != "25" {
		t.Fatal("default")
	}
}

func TestErrorsAndFiles(t *testing.T) {
	c := New()
	if _, err := c.Require("b"); err == nil || !strings.Contains(err.Error(), "b") {
		t.Fatal(err)
	}
	c.Set("n", "x")
	if _, _, err := c.Uint("n"); err == nil {
		t.Fatal("want error")
	}
	if c.LoadJSON([]byte("[1]")) == nil {
		t.Fatal("array accepted")
	}
	dir := t.TempDir()
	f := filepath.Join(dir, "c.json")
	if err := os.WriteFile(f, []byte(`{"k":"v"}`), 0o600); err != nil {
		t.Fatal(err)
	}
	if ok, err := c.LoadFileOptional(f); !ok || err != nil {
		t.Fatal(ok, err)
	}
	if ok, err := c.LoadFileOptional(filepath.Join(dir, "none.json")); ok || err != nil {
		t.Fatal(ok, err)
	}
	c.Set("rt.token", "SECRETVALUE")
	if strings.Contains(c.String(), "SECRETVALUE") {
		t.Fatal("value leaked")
	}
}
