//go:build ignore

// RT-3688 manual check (docker + mssql/server image): sp_ApplyInvoiceWriteback against
// (a) the canonical dbo.MMEI_Collected, (b) one whose IssuedAt is int, then the 208 install order.
// Throwaway container rt3688-sql, fake rows only.
//
//	go run scripts/einvoice-writeback-check.go [old-writeback.sql]
//
// With an old writeback.sql it also shows the Msg 257 reproduction against schema (b).
package main

import (
	"crypto/rand"
	"encoding/hex"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"time"
)

const ctr = "rt3688-sql"

var pw, sqlcmd, db string

func docker(in string, a ...string) string {
	c := exec.Command("docker", a...)
	if in != "" {
		c.Stdin = strings.NewReader(in)
	}
	o, _ := c.CombinedOutput()
	return string(o)
}

func q(args ...string) string {
	a := append([]string{"exec", "-i", ctr, sqlcmd, "-C", "-S", "localhost", "-U", "sa", "-P", pw, "-f", "65001", "-d", db}, args...)
	return docker("", a...)
}

func main() {
	sqldir := "crates/dl-agent-einvoice/sql/"
	img := os.Getenv("MSSQL_IMAGE")
	if img == "" {
		img = "mcr.microsoft.com/mssql/server:2022-latest"
	}
	b := make([]byte, 8)
	rand.Read(b)
	pw = "Rt" + hex.EncodeToString(b) + "!aA1"
	defer exec.Command("docker", "rm", "-f", ctr).Run()
	if o := docker("", "run", "-d", "--name", ctr, "-e", "ACCEPT_EULA=Y", "-e", "MSSQL_SA_PASSWORD="+pw, img); strings.Contains(o, "Error") {
		fmt.Println(o)
		os.Exit(1)
	}
	for _, t := range []string{"/opt/mssql-tools18/bin/sqlcmd", "/opt/mssql-tools/bin/sqlcmd"} {
		if strings.Contains(docker("", "exec", ctr, "ls", t), t) && !strings.Contains(docker("", "exec", ctr, "ls", t), "No such") {
			sqlcmd = t
			break
		}
	}
	db = "master"
	for i := 0; i < 60; i++ {
		if strings.Contains(q("-Q", "SELECT 1 AS up"), "up") {
			break
		}
		time.Sleep(2 * time.Second)
	}
	for _, d := range []string{"ta", "tb", "tc"} {
		q("-Q", "CREATE DATABASE "+d)
	}
	put := func(p string) string {
		docker("", "cp", p, ctr+":/tmp/"+filepath.Base(p))
		return "/tmp/" + filepath.Base(p)
	}
	run := func(p string) {
		if o := q("-b", "-i", put(p)); strings.Contains(o, "Msg") {
			fmt.Println("  ", p, "->", strings.TrimSpace(o))
		}
	}
	call := func() {
		fmt.Println(q("-W", "-s", "|", "-Q", "EXEC dbo.sp_ApplyInvoiceWriteback @BillID='T1',@BillType='FO',@InvoiceNumber='0000042',@KyHieu='C26TAA',@MaCQT='',@IssuedAt='2026-12-01 10:00:00'; EXEC dbo.sp_ApplyInvoiceWriteback @BillID='T1',@BillType='FO',@InvoiceNumber='',@KyHieu='',@MaCQT='CQT-FAKE-1',@IssuedAt=NULL; SELECT Source,ID,InvoiceNumber,KyHieu,MaCQT,IssuedAt FROM dbo.MMEI_Collected"))
	}
	marker, wb := sqldir+"collect/00_marker_table.sql", sqldir+"writeback.sql"
	fmt.Println("== (a) canonical")
	db = "ta"
	run(marker)
	q("-Q", "INSERT dbo.MMEI_Collected(Source,ID,Ok) VALUES('FO','T1',1)")
	run(wb)
	call()
	fmt.Println("== (b) IssuedAt int, new SP")
	db = "tb"
	run(marker)
	q("-Q", "ALTER TABLE dbo.MMEI_Collected ADD IssuedAt2 int NULL; ALTER TABLE dbo.MMEI_Collected DROP COLUMN IssuedAt; EXEC sp_rename 'dbo.MMEI_Collected.IssuedAt2','IssuedAt','COLUMN'; INSERT dbo.MMEI_Collected(Source,ID,Ok,IssuedAt) VALUES('FO','T1',1,7)")
	run(wb)
	call()
	if len(os.Args) > 1 {
		fmt.Println("== (b) old SP (expect Msg 257)")
		run(os.Args[1])
		call()
	}
	fmt.Println("== 208 path: select SP before and after the install order")
	db = "tc"
	sp := sqldir + "collect/sp_SelectPendingPOS.sql"
	// Stub of the POS table the select reads, with one fake pending check.
	q("-Q", "CREATE TABLE dbo.Invoice(CheckNo int, InvStatus int, Status int, Refund int NULL, FolioNum int NULL, OpenTime datetime NULL, CloseTime datetime NULL); INSERT dbo.Invoice VALUES(900001,0,1,0,NULL,GETDATE(),NULL)")
	run(sp)
	fmt.Println(strings.TrimSpace(q("-Q", "EXEC dbo.sp_SelectPendingPOS")))
	for _, f := range []string{"00_marker_table.sql", "00a_marker_hash_type.sql", "01_source_hash.sql", "sp_SelectPendingPOS.sql"} {
		run(sqldir + "collect/" + f)
	}
	fmt.Println(strings.TrimSpace(q("-Q", "EXEC dbo.sp_SelectPendingPOS")))
}
