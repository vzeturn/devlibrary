# RT-3190 report
Status: DONE_WITH_CONCERNS. Branch imac/rt-2195-next-r, worktree /Users/imac/.claude/worktrees/rt3190, HEAD f68a891 (not pushed).

## Rebase (A1 ok)
git merge-base --is-ancestor origin/main HEAD -> exit 0. 5 commits replayed onto origin/main (d20f42c). Conflicts: parity_replay_live.rs (imports, union), CHANGELOG.md (union), known-diffs.txt and ops-registry.json (took main: main already carries the rt-2195 fix, so the "reopen grants" commit became src-empty), pins (rerere reused). Net diff vs origin/main: CHANGELOG +3, known-diffs (TableList table/table pins), scenarios po.yaml and table.yaml, parity_replay_live.rs. The 417c019 commit (ReOpenLog gap line + close-bill hash) became empty; replay passed without it.

## A2 gate
scripts/pda-sync-gate.sh cannot run on this iMac: dl-tds needs a TLS backend and macOS has none (SQL login fails "no TLS backend"); also heavy --submit job j-20261213T234136-9bf81f failed rc=127 (cargo not on PATH in submit env). Ran the same tests in Linux (image dl-agent-xbuild:local, SQL Server 2022 container, PDA_SYNC_TEST_SQL_REQUIRED=1, script /private/tmp/claude-501/-Users-imac-Projects-devlibrary/b3fcdfd3-19b5-4d82-be57-e3d6492cb499/scratchpad/rt3190-gate.sh) : cargo test -p dl-agent-pda-sync --test parity_replay_live --test parity_oracle_live: parity_oracle_live 1 passed; parity_replay_live 25 passed, 0 failed, 2 ignored (replay_currency, replay_giftcard: pre-existing RT-2195 ignores).

## A3
cargo test -p dl-agent-ops --test sql_pins: 7 passed (includes sql_variants). cargo test -p dl-agent-pda-sync (host, live tests skip): 49 result lines, all ok, 0 failed (lib 937 passed). No re-pin needed.

## Per-check vs POS WIN (the 9)
- check_merge: NOT replayed (README: open; ILSPY 20140-20148 SQL known but no scenario written)
- foc_settle: NOT replayed (no scenario)
- covers: N/A probably (only UPDATE tmpInvoice SET NGuest=1 found)
- items_move (existing target), table_transfer, item_qty: NOT replayed (needs owner: no matching POS WIN SQL in decompile). Related table change replay_table and PO replay_po pass.
- room_charge: NOT replayed (needs FO DB fixture)
- giftcard, currency: scenarios exist but are #[ignore] (giftcard: gift-card.md lacks whole 720 tmpTrn row; currency: LastTrn and tmpTrn *R columns unclassified).
So the gate is green but 0 of the 9 are proven equal; 2 have ignored scenarios, 7 have none.

## Concerns
- gate script on macOS always fails; needs Linux runner or a heavy-remote Linux host. Suggest live-sql-host.sh dispatch to docker when uname=Darwin.
- Closing the 9 needs owner/decompile evidence (check_merge SQL is the only one with evidence in hand).
