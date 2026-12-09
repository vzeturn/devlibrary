# dl-parity-oracle

POS WIN parity oracle, step 1 (pda-order ADR 0244, RT-2195): snapshot a SQL Server database and diff two
snapshots table by table and column by column. Runs anywhere (no Windows) against any dl-tds connection.

```text
parity-oracle snapshot --sql <dl-tds URL> [--database DB] [--tables a,b] --out DIR   # or PARITY_ORACLE_SQL=<URL>
parity-oracle diff <A> <B> [--rules oracle-ignore.toml] --out DIR
```

- `snapshot`: every user table (or `--tables`), SELECT only; rows ordered by primary key (no key: every column),
  one `<schema>.<table>.jsonl` per table + `manifest.json` (columns, key, row count, SHA-256 of the file).
- `diff`: A is the reference (POS WIN), B the branch under test (agent verb): rows `missing` (A only), `extra`
  (B only), `changed` (columns listed); tables or columns on one side only. Writes `report.json` + `report.md`.
- Exit codes: 0 equal, 1 differences, 2 error (as pda-order `tools/report-parity/compare.mjs`).

## oracle-ignore.toml

Sections `ignore_table`, `ignore_column`, `remap`, `round` (with `decdiv` 1, 10, 100 ...), `trim`; each has
`match` (glob or array of globs, `Column` or `Table.Column`, `*`/`?`, case-insensitive) and a non-empty `reason`.
A rule without a reason, an unknown section or key is exit 2. See the module docs of `src/rules.rs`.

PR gate, scenarios and the verbs with no replay: `crates/dl-agent-pda-sync/scenarios/README.md`.

Live test: `crates/dl-agent-pda-sync/scripts/live-sql-host.sh parity_oracle_live` (two fixture clones, one verb pair
on clone B, exact diff).
