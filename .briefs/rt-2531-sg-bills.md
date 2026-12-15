---
goal: Find root cause and fix the 7 Victory SG FO bills still failing each cycle (band FO:9798,16599,17799,18438,26586; amount-mismatch FO:14764,24821) in crates/dl-agent-einvoice
acceptance:
  - {check: "regression tests for each bill class added and pass", verify: "cargo test -p dl-agent-einvoice"}
  - {check: "SG tenant mapping vs agent confirmed", verify: "report states mapping evidence"}
  - {check: "no PII exported", verify: "report review"}
model: sonnet
budget: {wall: 60m, tokens: 800000}
authority: edit/commit in worktree only; no merge, no deploy; prod reads masked read-only
refs: [RT-2531, RT-2324, PR#409]
---
# Brief RT-2531 — Victory SG: 7 bill FO cũ vẫn lỗi mỗi chu kỳ

Repo: /Users/imac/Projects/devlibrary (worktree riêng từ main, nhánh imac/rt-2531-sg-bills).
Bối cảnh: PR #409 (RT-2324) đã merge; Wyndham và Victory VT sạch. Victory SG còn 7 bill cũ lỗi mỗi chu kỳ:
- band (VAT ngoài khung): FO:9798, 16599, 17799, 18438, 26586
- amount-mismatch: FO:14764, 24821
Việc: tìm nguyên nhân gốc từng bill (đọc code crates/dl-agent-einvoice: fo_net.rs, money.rs, fo.rs; dùng dữ liệu đã có/log; KHÔNG xuất PII khách thật, chỉ đọc masked), sửa tối thiểu kèm test hồi quy, chạy cargo test -p dl-agent-einvoice (lệnh >60s: HEAVY_REMOTE=1 heavy.sh --submit --rt 2531 -- <lệnh>).
Xác nhận thêm: tenant SG đúng (verify chọn demo-victory-hotel-saigon-abd9a7, chưa đối chiếu mapping agent).
Không merge/deploy. Commit, ghi report vào .briefs/rt-2531-report.md.
Trả lời <=10 dòng: status | SHA | tests | open risks.