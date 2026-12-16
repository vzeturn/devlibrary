package main

// RT-3590 slice 4: Go port of the old pda-sync oracle schema shell check. RT-2195 (ADR 0244): build SMILE_POS +
// SMILE_FO from the schema-only vendor scripts and the synthetic seed on one throwaway SQL Server container, then
// check: 0 errors, object counts as expected, no top-level INSERT/BULK in the two schema files. Run under heavy.sh:
//   ~/.claude/scripts/heavy.sh go run -C tools/dlops . oracle-schema-check
// The sa password is random and never printed; the container is removed on exit. Exit 0 pass, 1 check failed,
// 2 setup failed.

import (
	"crypto/rand"
	"encoding/hex"
	"fmt"
	"os"
	"path/filepath"
	"regexp"
	"strings"
	"time"
)

var (
	oracleMsgErr  = regexp.MustCompile(`(?m)^Msg [0-9]+, Level (1[1-9]|2[0-5]),`)
	oracleRawIns  = regexp.MustCompile(`(?i)^\s*(INSERT|BULK)`)
	oracleUpIns   = regexp.MustCompile(`^\s*(INSERT|BULK)`)
	oracleGo      = regexp.MustCompile(`^GO\r?$`)
	oracleBlank   = regexp.MustCompile(`^\s*(--.*)?\r?$`)
	oracleCreate  = regexp.MustCompile(`^\s*CREATE\s`)
	oracleCreate2 = regexp.MustCompile(`^\s*CREATE\s+(TABLE|TYPE|UNIQUE|CLUSTERED|NONCLUSTERED|INDEX)`)
)

var oracleExpected = map[string]string{
	"SMILE_POS": "D=62 FN=18 IF=2 P=365 PK=122 TF=5 TR=2 U=428 V=3",
	"SMILE_FO":  "D=5 FN=23 IF=1 P=869 PK=50 TR=45 U=545 UQ=1 V=34",
}

// topLevelInsertCount counts INSERT/BULK statements outside CREATE PROCEDURE/FUNCTION/VIEW/TRIGGER batches.
func topLevelInsertCount(text string) int {
	body, first, cm, n := false, true, false, 0
	for _, line := range strings.Split(text, "\n") {
		u := strings.ToUpper(line)
		switch {
		case oracleGo.MatchString(u):
			body, first, cm = false, true, false
			continue
		case first && cm:
			if strings.Contains(u, "*/") {
				cm = false
			}
			continue
		case first && strings.HasPrefix(strings.TrimLeft(u, " \t"), "/*"):
			if !strings.Contains(u, "*/") {
				cm = true
			}
			continue
		case first && oracleBlank.MatchString(u):
			continue
		}
		if first {
			first = false
			if oracleCreate.MatchString(u) && !oracleCreate2.MatchString(u) {
				body = true
			}
		}
		if !body && oracleUpIns.MatchString(u) {
			n++
		}
	}
	return n
}

func rawInsertCount(text string) int {
	n := 0
	for _, l := range strings.Split(text, "\n") {
		if oracleRawIns.MatchString(l) {
			n++
		}
	}
	return n
}

// joinEquals mirrors: tr -d '\r' | grep = | tr '\n' ' ' | sed 's/ $//'.
func joinEquals(txt string) string {
	var keep []string
	for _, l := range strings.Split(strings.ReplaceAll(txt, "\r", ""), "\n") {
		if strings.Contains(l, "=") {
			keep = append(keep, l)
		}
	}
	return strings.Join(keep, " ")
}

type oracleSchema struct {
	r      oracleRunner
	sqlDir string
	tag    string
	name   string
	pw     string
	sleep  func(time.Duration)
	now    func() time.Time
	stdout func(string)
	stderr func(string)
}

func (s *oracleSchema) dockerRun() []string {
	return []string{"run", "-d", "--name", s.name, "-e", "ACCEPT_EULA=Y", "-e", "MSSQL_SA_PASSWORD=" + s.pw,
		"-v", s.sqlDir + ":/sql:ro", "mcr.microsoft.com/mssql/server:" + s.tag}
}

func (s *oracleSchema) qArgs(args ...string) []string {
	return append([]string{"exec", s.name, "sh", "-c",
		`SQLCMDPASSWORD="$MSSQL_SA_PASSWORD" /opt/mssql-tools18/bin/sqlcmd -C -S localhost -U sa "$@"`, "sh"}, args...)
}

func (s *oracleSchema) q(args ...string) (string, int) { return s.r.out("docker", s.qArgs(args...)...) }
func (s *oracleSchema) qBoth(args ...string) (string, int) {
	return s.r.both("docker", s.qArgs(args...)...)
}

func (s *oracleSchema) run() int {
	defer s.r.both("docker", "rm", "-f", s.name)
	if _, rc := s.r.both("docker", s.dockerRun()...); rc != 0 {
		return 2
	}
	ready := false
	for i := 0; i < 90; i++ {
		txt, _ := s.r.both("docker", "logs", s.name)
		if strings.Contains(txt, "SQL Server is now ready for client connections") {
			ready = true
			break
		}
		s.sleep(2 * time.Second)
	}
	if !ready {
		s.stderr("SQL Server " + s.tag + " did not start")
		return 2
	}
	s.sleep(5 * time.Second)
	if _, rc := s.q("-b", "-Q", "CREATE DATABASE SMILE_POS COLLATE SQL_Latin1_General_CP1_CI_AS; ALTER DATABASE SMILE_POS SET COMPATIBILITY_LEVEL = 130;\n"+
		" CREATE DATABASE SMILE_FO COLLATE SQL_Latin1_General_CP1_CI_AS; ALTER DATABASE SMILE_FO SET COMPATIBILITY_LEVEL = 140;\n"+
		" CREATE DATABASE SMILE_SVR COLLATE SQL_Latin1_General_CP1_CI_AS;"); rc != 0 {
		return 2
	}
	fail := false
	for _, st := range [][2]string{{"SMILE_POS", "smile_pos_vendor_schema.sql"}, {"SMILE_FO", "smile_fo_vendor_schema.sql"}, {"SMILE_POS", "smile_pos_oracle_seed.sql"}} {
		t0 := s.now()
		log, _ := s.qBoth("-d", st[0], "-I", "-i", "/sql/"+st[1])
		errs := len(oracleMsgErr.FindAllString(log, -1))
		s.stdout(fmt.Sprintf("== %s into %s: errors=%d (%d s)", st[1], st[0], errs, int(s.now().Sub(t0).Seconds())))
		if errs != 0 {
			fail = true
			s.stdout(firstErrorLines(log, 40))
		}
	}
	for _, db := range []string{"SMILE_POS", "SMILE_FO"} {
		txt, _ := s.q("-d", db, "-h", "-1", "-W", "-s", "=", "-Q",
			"SET NOCOUNT ON; SELECT RTRIM(type), COUNT(*) FROM sys.objects WHERE is_ms_shipped = 0 GROUP BY type ORDER BY 1")
		got := joinEquals(txt)
		s.stdout(fmt.Sprintf("== %s objects: %s", db, got))
		if got != oracleExpected[db] {
			s.stdout("   expected:     " + oracleExpected[db])
			fail = true
		}
	}
	txt, _ := s.q("-d", "SMILE_POS", "-h", "-1", "-W", "-Q",
		"SET NOCOUNT ON; SELECT COUNT(*) FROM dbo.GlobPara; SELECT COUNT(*) FROM dbo.ItemDef; SELECT COUNT(*) FROM dbo.TableList; SELECT COUNT(*) FROM SMILE_SVR.dbo.ListData")
	s.stdout("== seed rows (GlobPara ItemDef TableList SMILE_SVR.ListData): " + strings.ReplaceAll(strings.ReplaceAll(txt, "\r", ""), "\n", " "))
	for _, f := range []string{"smile_pos_vendor_schema.sql", "smile_fo_vendor_schema.sql"} {
		b, err := os.ReadFile(filepath.Join(s.sqlDir, f))
		if err != nil {
			s.stderr(err.Error())
			return 2
		}
		top := topLevelInsertCount(string(b))
		s.stdout(fmt.Sprintf("== %s: grep -ciE '^\\s*(INSERT|BULK)' = %d (inside module bodies), top-level INSERT/BULK = %d", f, rawInsertCount(string(b)), top))
		if top != 0 {
			fail = true
		}
	}
	if fail {
		s.stdout("== RESULT: FAIL")
		return 1
	}
	s.stdout("== RESULT: PASS")
	return 0
}

// firstErrorLines mirrors: grep -A1 -E '^Msg ..., Level (11-25),' | head -n.
func firstErrorLines(log string, max int) string {
	lines := strings.Split(log, "\n")
	var out []string
	for i, l := range lines {
		if oracleMsgErr.MatchString(l) {
			out = append(out, l)
			if i+1 < len(lines) {
				out = append(out, lines[i+1])
			}
		}
	}
	if len(out) > max {
		out = out[:max]
	}
	return strings.Join(out, "\n")
}

func cmdOracleSchemaCheck(args []string) error {
	root, err := repoRoot()
	if err != nil {
		return err
	}
	b := make([]byte, 12)
	if _, err := rand.Read(b); err != nil {
		return err
	}
	s := &oracleSchema{
		r:      execRunner{},
		sqlDir: filepath.Join(root, "crates", "dl-agent-pda-sync", "testdata", "sql", "oracle"),
		tag:    envNonEmpty("MSSQL_TAG", "2022-latest"),
		name:   fmt.Sprintf("dl-oracle-schema-%d", os.Getpid()),
		pw:     "Ora" + hex.EncodeToString(b) + "!a",
		sleep:  time.Sleep,
		now:    time.Now,
		stdout: func(t string) { fmt.Println(t) },
		stderr: func(t string) { fmt.Fprintln(os.Stderr, t) },
	}
	if rc := s.run(); rc != 0 {
		return exitCode(rc)
	}
	return nil
}
