package main

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestXbuildDockerfileMatchesSetup(t *testing.T) {
	b, err := os.ReadFile(filepath.Join("..", "..", "scripts", "xbuild", "Dockerfile"))
	if err != nil {
		t.Fatal(err)
	}
	for _, l := range xbuildSetup {
		if strings.HasPrefix(l, "export ") {
			continue
		}
		if !strings.Contains(string(b), l) {
			t.Errorf("Dockerfile lacks setup step %q", l)
		}
	}
}

func TestNoGoSourceReferencesSetupSh(t *testing.T) {
	files, err := filepath.Glob("*.go")
	if err != nil {
		t.Fatal(err)
	}
	for _, f := range files {
		if f == "xbuildsetup_test.go" {
			continue
		}
		b, err := os.ReadFile(f)
		if err != nil {
			t.Fatal(err)
		}
		if strings.Contains(string(b), "xbuild/setup.sh") || strings.Contains(string(b), `"setup.sh"`) {
			t.Errorf("%s references the removed setup.sh", f)
		}
	}
}

func TestWithXbuildSetup(t *testing.T) {
	out := string(withXbuildSetup([]byte("#!/usr/bin/env bash\necho hi\n")))
	if !strings.HasPrefix(out, "#!/usr/bin/env bash\nxbuild_setup() {") || !strings.HasSuffix(out, "}\necho hi\n") {
		t.Fatalf("bad injection: %q", out)
	}
}
