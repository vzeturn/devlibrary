# Agent SR: ngân sách độ trễ round-trip SaaS -> dl-agent (RT-1161, tách từ RT-1139)

Ngày: 2026-11-25. Chỉ tài liệu, không sửa mã.

## 1. Trạng thái nói thẳng

**Chưa có số đo p50/p95 thật.** Phiên cloud không có đường mạng tới dl-agent trên SR nên không đo được round-trip thật. Theo chỉ đạo của chủ dự án (25/11): bỏ so sánh với IIS; thay vào đó tự đánh giá độ trễ IIS server -> database server rồi đặt mốc cho đường cloud. Tài liệu này là ngân sách suy ra từ mã và kiến trúc. Các con số "mục tiêu" là đề xuất, chưa phải kết quả đo.

## 2. Đường đi của một lệnh

Đường IIS on-prem: web app -> SQL Server trong cùng LAN (một hop LAN, thường 0.3-2 ms mỗi lần gọi proc). Độ trễ chủ yếu là thời gian chạy proc.

Đường SaaS: SaaS -> kết nối WebSocket do agent giữ sẵn (`crates/dl-agent-pms/src/conn.rs`, heartbeat + `idle_timeout`; không phải poll) -> `SqlExecutor::execute` (`exec/mod.rs`) -> SQL Server cục bộ trên SR -> trả kết quả về cùng kết nối. Vì kết nối đã mở, mỗi lệnh chỉ trả thêm: 1 RTT internet SaaS<->SR, giải mã/ký lệnh, chạy SQL (như IIS), mã hoá kết quả.

Vậy: độ trễ SaaS = độ trễ IIS (thời gian SQL) + RTT internet (cố định, không tối ưu được trong agent) + phần xử lý của agent (tối ưu được).

## 3. Ngân sách đề xuất (chờ chủ dự án chốt)

| Thành phần | Mục tiêu | Ai kiểm soát |
|---|---|---|
| RTT internet SaaS<->SR | đo thực tế; coi là cố định | hạ tầng/ISP |
| Phần agent thêm (giải mã, xác thực, dispatch, đóng gói kết quả) | p95 <= 10 ms cho op đọc nhỏ | dl-agent |
| SQL | ngang IIS (cùng proc/select) | DB |
| Tổng op đọc nhỏ (vd `fo.hotelDate.get`, `pos.menu.items`) | p95 <= RTT + 30 ms | |
| Tổng op ghi (vd `pos.check.pay`, có journal) | p95 <= RTT + 60 ms | |
| Op nặng (`fo.dashboard.*`, tới 10000 dòng) | p95 <= RTT + 500 ms; cần phân trang/nén nếu vượt | |

Các ngưỡng trên là điểm khởi đầu hợp lý, không phải kết quả đo.

## 4. Cách đo (để chạy khi có máy trong mạng SR)

1. Chạy từ một máy có đường tới hub/agent SR (iMac hoặc máy ở SR), ngoài giờ cao điểm và một lần trong giờ cao điểm.
2. Chọn lệnh chính: `fo.hotelDate.get`, `fo.inhouse.list`, `fo.reservation.list`, `pos.menu.items`, `pos.check.list`, `pos.check.pay` (ghi, dùng `request_key` thử), `fo.dashboard.today`.
3. Mỗi lệnh: 5 lần khởi động bỏ đi, rồi >= 200 mẫu tuần tự (và một lượt 10 lệnh song song), ghi thời gian từ lúc gửi tới lúc nhận kết quả, tách riêng thời gian SQL (`pms.op_dry_run`/log agent) khỏi RTT.
4. Đường đối chiếu IIS không còn bắt buộc; chỉ cần đo SQL cục bộ trên SR (cùng câu lệnh) để biết phần SQL.
5. Báo p50, p95, p99, số mẫu, thời điểm đo, và RTT ping tới SR.

## 5. Việc còn lại

- Lần đo 1 (mục 6) và lần đo 2 (mục 7) đã có; còn lượt giờ cao điểm (chạy `scripts/latency-probe`, mục 7.3).
- Chủ dự án chốt ngưỡng p95 sau khi xem số đo (tiêu chí 3).

## 6. Số đo lần 1 (RT-1232, 2026-11-25 16:52–16:55 UTC, ngoài giờ cao điểm)

Đo từ iMac qua `azolo-demo-pms` (Fly) tới dl-agent 1.3.46 ở SR. Mỗi lệnh: 5 lần khởi động bỏ đi, rồi mẫu tuần tự và một lượt 10 lệnh song song. Đơn vị ms, đầu-cuối (gồm chặng iMac->Fly).

| Lệnh | n | p50 | p95 | p99 | 10 song song p50 / p95 |
|---|---|---|---|---|---|
| `fo.hotelDate.get` | 60* | 250.7 | 327.9 | 476.7 | 480.7 / 529.7 |
| `pos.menu.items` | 200 | 312.3 | 372.5 | 462.5 | 964.9 / 1138.5 |
| `pos.check.list` | 200 | 232.5 | 239.4 | 247.0 | 484.5 / 548.8 |

\* `fo.hotelDate.get` dừng ở 60 mẫu sau 5 lỗi liên tiếp 503 `SITE_OFFLINE`.

- Mốc không qua agent: `/health` p50 159.3, p95 163.0 (n=200). Ping iMac->Fly trung bình 90.4 ms (min 83.5).
- Metrics phía app trước lần đo: phần site (mạng + agent + SQL) trung bình ~107 ms trên 571 op; phần cloud ~4 ms.
- Ước lượng: phần SaaS->SR (trừ chặng iMac->Fly ~160 ms) cho op đọc nhỏ khoảng 75–150 ms p50.
- Bỏ qua `pos.check.pay`: không có chế độ dry-run (`pms.op_dry_run` chưa tồn tại), không ghi thử trên khách sạn thật.
- Không ping được SR (không biết IP, agent không có probe mạng). Không tách được thời gian SQL: `sql.perf` chỉ thấy kết nối tên `dl-agent`, module PMS kết nối bằng `dl-agent-<version>`.
- Còn lại: `fo.inhouse.list`, `fo.reservation.list`, `fo.dashboard.today`; một lượt đo giờ cao điểm; sửa tên kết nối để `sql.perf` tách được SQL.

## 7. Số đo lần 2 (RT-1232, 2026-11-25 18:45–19:07 UTC = 01:45–02:07 GMT+7, ngoài giờ cao điểm)

Đo từ iMac qua `azolo-demo-pms` (Fly) tới dl-agent ở SR bằng `scripts/latency-probe/probe.mjs`. Mỗi route: 5 lần khởi động bỏ đi, mẫu tuần tự cách nhau 150 ms, rồi một lượt 10 lệnh song song. Đơn vị ms, đầu-cuối (gồm chặng iMac->Fly). `fo.dashboard.today` không có route riêng: `GET /dashboard` trả `AGENT_TENANT_UNSUPPORTED` trên tenant agent; op này được `GET /dashboard/overview` gọi cùng các op số liệu RT-1079 (`houseMix`, `rooms`, ... theo azolo-pms master), nên số của `fo.dashboard.today` là dòng `/dashboard/overview`.

| Route (op dl-agent gọi) | Cache API | n | p50 | p95 | p99 | 10 song song p50 / p95 |
|---|---|---|---|---|---|---|
| `/health` (không qua agent) | - | 200 | 155.2 | 161.2 | 170.4 | 269.3 / 345.7 |
| `/workspace/frontdesk/today?blocks=inHouse` (`fo.hotelDate.get`, `fo.inhouse.list`), mẫu cách 5.2 s | trượt | 40 | **233.5** | **297.3** | 302.6 | 591.3 / 656.7 † |
| cùng route, mẫu cách 150 ms | phần lớn trúng (5 s) | 200 | 167.9 | 247.9 | 255.5 | 224.3 / 283.5 |
| `/reservations` (`fo.hotelDate.get`, `fo.reservation.list`, `fo.inhouse.list`) | không | 200 | **647.4** | **770.4** | 849.8 | 1869.3 / 2410.0 |
| `/workspace/frontdesk/today` (hotelDate, arrivals, departures, inhouse) | phần lớn trúng (5 s) | 200 | 163.1 | 255.6 | 277.9 | 186.8 / 235.7 |
| `/dashboard/overview` (`fo.dashboard.today` + hotelDate, arrivals, departures, inhouse, op số liệu RT-1079; cache 10 s phần live) | một phần | 196 ‡ | 284.7 | 387.0 | 416.1 | 250.7 / 322.6 |

† Lượt song song mở 10 kết nối TLS mới tới Fly, nên cộng thêm bắt tay TLS.
‡ 4 lỗi 503 `SITE_OFFLINE` rải rác (giống lần 1), không có 5 lỗi liên tiếp.

### 7.1 Đọc số

- Phần SaaS->SR (trừ mốc `/health` ~155 ms của chặng iMac->Fly): `fo.inhouse.list` (233 phòng đang ở) khoảng **80 ms p50 / 140 ms p95**; `/reservations` (3 op) khoảng **490 ms p50 / 610 ms p95**, là màn nặng nhất đã đo và là ứng viên đầu tiên cho tối ưu (gộp op, phân trang).
- Cache 5 s của workspace và 10 s của overview che phần lớn chi phí agent khi người dùng tải lại; số "trúng cache" không dùng để chốt ngưỡng agent.
- Lần đo cách 5.2 s phải giữ kết nối ấm bằng `/health` không tính giờ: nếu không, keep-alive 4 s của undici đóng kết nối và mỗi mẫu cộng thêm ~180 ms bắt tay TLS (lượt thử đầu: p50 415 ms, đã bỏ).
- `SITE_OFFLINE` lặp lại ở cả hai lần đo (5/65 lần 1, 4/200 lần 2): đáng một yêu cầu riêng để xem heartbeat/kết nối agent có chập chờn không.

### 7.2 Vẫn chưa làm được

- Tách thời gian SQL: `sql.perf` chưa thấy kết nối của module PMS (tên `dl-agent-<version>`).
- Ping trực tiếp tới SR: không có IP/probe mạng.
- `pos.check.pay`: không có dry-run, không ghi thử trên khách sạn thật.

### 7.3 Chạy lại (giờ cao điểm hoặc sau tối ưu)

Công cụ: `scripts/latency-probe/` (README ở đó). Khoá `AZOLO_DEMO_VIRTUAL_CLERK_*`, `AZOLO_DEMO_POS_CASHIER_PIN` đã có trong kit cloud của DevLibrary (RT-1232) và trong `~/.config/rt-kits/smile-pms.env` trên iMac. Đường đo là HTTPS công khai tới `azolo-demo-pms.pms.id.vn`, nên phiên cloud chạy được nếu proxy cho ra host đó; nếu bị chặn thì iMac chạy.

## 8. Số đo lần 3 (RT-1161, 2026-11-27 02:43–02:53 UTC = 09:43–09:53 GMT+7, giờ cao điểm sáng)

Cùng cách đo mục 7: `node scripts/latency-probe/probe.mjs --samples 200 --gap 150` từ iMac, qua `azolo-demo-pms` tới dl-agent ở SR; 5 lần khởi động bỏ đi, 200 mẫu tuần tự mỗi route, một lượt 10 song song. Đơn vị ms, đầu-cuối. "Phần SaaS->SR" = trừ mốc `/health` (p50 163.3).

| Route | n | p50 | p95 | p99 | Phần SaaS->SR p50 | 10 song song p50 / p95 |
|---|---|---|---|---|---|---|
| `/health` (không qua agent) | 200 | 163.3 | 206.6 | 222.3 | - | 195.7 / 264.5 |
| `fo.hotelDate.get` | 200 | 224.4 | 259.8 | 290.2 | ~61 | 203.3 / 287.8 |
| `pos.check.list` | 200 | 224.2 | 237.1 | 274.9 | ~61 | 213.5 / 292.7 |
| `fo.inhouse.list` (+hotelDate; cache 5 s trúng) | 200 | 176.0 | 233.3 | 259.7 | ~13 | 214.9 / 276.2 |
| `frontdesk.today` (4 op; cache 5 s trúng) | 200 | 180.8 | 301.9 | 335.6 | ~18 | 192.4 / 257.7 |
| `dashboard.overview` (7 op; cache một phần) | 200 | 233.1 | 327.5 | 359.8 | ~70 | 230.8 / 292.0 |
| `fo.reservation.list` (`/reservations`, 3 op, không cache) | 200 | **604.5** | **721.6** | 884.2 | ~441 | 1681.3 / 2669.7 |

- Không có lỗi 5xx nào trong lượt này (lần 1-2 có `SITE_OFFLINE` rải rác).
- `pos.menu.items` không đo được trong lượt này: route trả `422 VALIDATION` (thiếu `menuNo`). Đã đo bù ở mục 8.2.
- Giờ cao điểm gần như không làm chậm so với lần 2 ngoài giờ: `/reservations` 604/722 so với 647/770, `dashboard.overview` 233/328 so với 285/387. Nghĩa là độ trễ bị chi phối bởi số op tuần tự và RTT, không phải tải SR.
- 10 song song trên `/reservations` p95 2.67 s: hàng đợi tuần tự của agent trên một kết nối; đây là điểm RT-1162 cần giải quyết trước.

### 8.1 Đề xuất ngưỡng p95 (chờ chủ dự án chốt, tiêu chí 3)

Chủ dự án (25/11) không cần so IIS: mục tiêu là cloud sát độ trễ IIS -> DB trong cùng LAN (vài ms mỗi truy vấn), nên phần agent cộng thêm phải nhỏ so với RTT internet. Số đo cho thấy op đọc nhỏ đã cách mốc `/health` chừng 60 ms p50; màn nhiều op nặng hơn nhiều. Đề xuất, tính **trên mốc `/health` đo cùng lúc**:

| Loại lệnh | Ngưỡng p95 đề xuất (cộng vào `/health` p95) | Hiện tại (lần 3) | Đạt? |
|---|---|---|---|
| Op đọc nhỏ (1-2 op: `fo.hotelDate.get`, `pos.check.list`, `fo.inhouse.list`) | +80 ms | +30 đến +55 ms | Đạt |
| Màn tổng hợp 4-7 op (`frontdesk.today`, `dashboard.overview`) | +150 ms | +95 đến +120 ms | Đạt |
| Màn 3 op không cache (`/reservations`) | +350 ms | +515 ms | **Chưa** (ứng viên tối ưu RT-1162) |
| Lệnh ghi (`pos.check.pay`) | +120 ms | chưa đo (không có dry-run) | Chưa đo |
| 10 yêu cầu song song, màn nặng | p95 <= 1.0 s | 2.67 s | **Chưa** |

Đo lại bằng cùng lệnh sau mỗi bước tối ưu; `/health` p95 dao động ~160-210 ms giữa các lần nên luôn so theo mốc cùng lượt.

### 8.2 Đo bù `pos.menu.items` (RT-1161, 2026-11-27 04:05–04:07 UTC = 11:05–11:07 GMT+7)

Probe đã sửa gửi `?menuNo=1` (route bắt buộc `menuNo`). Cùng cách đo: `--samples 200 --gap 150 --only pos.menu.items`, 5 lần khởi động bỏ đi, 200 mẫu tuần tự, một lượt 10 song song, không lỗi.

| Route | n | p50 | p95 | p99 | 10 song song p50 / p95 |
|---|---|---|---|---|---|
| `pos.menu.items` (`/pos/menu/items?menuNo=1`) | 200 | 319.6 | 387.5 | 445.3 | 548.3 / 884.6 |

- So với mốc `/health` (~160 ms p50): phần SaaS->SR khoảng **+160 ms p50 / +180 ms p95**, cao hơn op đọc nhỏ khác (+60 ms) vì op này chạy 2 truy vấn tuần tự (`RVCItemMenu`, `ItemDef`). Với ngưỡng đề xuất "+80 ms cho op đọc nhỏ" thì **chưa đạt**; đề xuất xếp nó vào nhóm "op 2 truy vấn: +200 ms" hoặc gộp 2 truy vấn thành một JOIN (việc cho RT-1162).
- Thực đo trên dữ liệu demo: menu 1-3, 5, 10 đều trả mảng rỗng (2 byte), nên chưa phản ánh thời gian truyền/đọc của thực đơn thật vài trăm món; số trên là cận dưới.
- `pos.check.pay` vẫn không đo: không có dry-run, không ghi thử trên khách sạn thật; lý do bỏ này cần chủ dự án duyệt cùng ngưỡng ở 8.1.

## 9. Số đo lần 4 và A/B (RT-1162, 2026-11-27 19:45-20:20 GMT+7, buổi tối)

Cùng cách đo mục 8 (`probe.mjs --samples 200 --gap 150`, iMac -> `azolo-demo-pms` -> dl-agent máy SR). Thay đổi thử: PR #191, agent đọc socket 2 ms thay vì 25 ms khi còn op đang chạy.

| Lệnh | Lần 3 (sáng, agent cũ hơn, chưa ghi phiên bản) p50 / p95 | 1.3.63 (có PR #191) p50 / p95 | 1.3.64 (bỏ PR #191) p50 / p95 |
|---|---|---|---|
| `/health` (không qua agent) | 163.3 / 206.6 | 157.2 / 223.2 | 153.1 / 189.6 |
| `fo.hotelDate.get` | 224.4 / 259.8 | 320.5 / 366.7 | 336.7 / 400.0 |
| `pos.check.list` | 224.2 / 237.1 | 320.3 / 368.7 | 336.2 / 397.3 |
| `fo.reservation.list` | 604.5 / 721.6 | 926.6 / 1288 | dừng sau 10 mẫu (một mẫu > 5 s) |

Đọc số:
- PR #191 không gây chậm: bản bỏ PR #191 (1.3.64) còn chậm hơn một chút (+16 ms p50 trên op đọc nhỏ) nên lợi ích thật của PR khoảng 15-20 ms/op, đúng kỳ vọng "bớt phần chờ đọc socket".
- Cả hai bản đều chậm hơn lần 3 khoảng +95 ms p50 trên op đọc nhỏ và +320 ms trên `/reservations`, trong khi `/health` giữ nguyên. Nên phần tăng nằm sau SaaS (agent, SQL SR hoặc phía azolo-demo-pms), không do PR #191 và không do mạng iMac -> Fly.
- Nghi vấn chưa kiểm chứng: máy SR hiện chạy thêm einvoice (30 s/chu kỳ), backup, pda-sync, arrival; pool SQL `SMILE_FO` max 4 đã có `waits: 7`; đo vào buổi tối khác buổi sáng; agent đã qua nhiều bản từ lần 3 tới 1.3.63 (phiên bản lần 3 chưa ghi lại).
- Tiêu chí 1 (p95 đạt ngưỡng) **chưa đạt**: op đọc nhỏ +143 ms p95 so với ngưỡng +80 ms; `/reservations` chưa đạt. Tiêu chí 2 (có số trước/sau cùng cách đo) đã có. Chưa thấy lệnh lỗi hay mất lệnh trong lượt đo (`ops_failed` 7 trên 517 op là tích lũy từ trước, chưa phân tích).
- Việc tiếp theo đề xuất: (a) đo lại buổi sáng cùng giờ lần 3 để loại yếu tố giờ; (b) thêm số đo thời gian từng op trong agent (hàng đợi, SQL, đóng gói) vào heartbeat; (c) tăng `max` pool `SMILE_FO` và so `waits`; (d) phía SaaS gộp/song song 3 op của `/reservations`; (e) `pos.menu.items` JOIN 1 truy vấn trong manifest.

## 10. Số đo lần 5: giờ cao điểm sáng (RT-1162, 2026-11-28 09:36-09:53 GMT+7)

Cùng cách đo mục 8 (`probe.mjs --samples 200 --gap 150`, iMac -> `azolo-demo-pms` -> dl-agent máy SR), 200 mẫu tuần tự, không lỗi. Agent trên SR là bản canary mới nhất lúc đo.

| Lệnh | Lần 5 sáng p50 / p95 | Lần 4 tối (1.3.63) p50 / p95 | Lần 3 (sáng, agent cũ) p50 / p95 |
|---|---|---|---|
| `/health` | 151.2 / 207.7 | 157.2 / 223.2 | 163.3 / 206.6 |
| `fo.hotelDate.get` | 313.9 / 366.7 | 320.5 / 366.7 | 224.4 / 259.8 |
| `pos.check.list` | 305.6 / 341.6 | 320.3 / 368.7 | 224.2 / 237.1 |
| `pos.menu.items` | 431.4 / 492.2 | - | - |
| `fo.reservation.list` | 866.3 / 971.6 | 926.6 / 1288 | 604.5 / 721.6 |

Đọc số:
- Giờ trong ngày **không** phải nguyên nhân: sáng cao điểm gần như bằng tối (op đọc nhỏ 314 so với 320 ms p50). Loại giả thuyết (a).
- Mức tăng so với lần 3 (+90 ms p50 op nhỏ, +260 ms `/reservations`) là thật và ổn định, nên do thay đổi giữa lần 3 và nay: phiên bản agent (lần 3 chưa ghi bản) hoặc tải thêm trên máy SR (einvoice, pda-sync, backup, arrival). `/health` không đổi nên không do mạng hay SaaS.
- Tiêu chí 1 vẫn **chưa đạt** (op đọc nhỏ +160 ms p95 trên mốc `/health` so với ngưỡng +80 ms; `/reservations` +765 ms so với +350 ms). Tiêu chí 2 có số đo; chưa thấy lệnh lỗi hay mất lệnh.
- Việc tiếp (theo thứ tự): (b) số đo thời gian từng op trong agent (hàng đợi, SQL, đóng gói) vào heartbeat để chỉ ra +90 ms nằm ở đâu; (c) tăng `max` pool `SMILE_FO` và so `waits`; chạy lại probe với agent đã tắt thử einvoice/pda-sync để kiểm tra giả thuyết tải; (d) phía SaaS gộp/song song 3 op `/reservations`; (e) `pos.menu.items` JOIN 1 truy vấn.

## 11. Bench cục bộ: nới pool SQL dùng chung (RT-1162, 2026-12-08)

Nguyên nhân chính của p95 2,67 s khi chạy 10 song song là pool SMILE_FO trong `sql.json` chỉ có tối đa 4 phiên (lần 5 ghi max 4, waits 7), trong khi agent chạy tới 8 op cùng lúc. Bản sửa: khi module ops mở pool dùng chung, nó nâng sàn lên `MAX_OPEN_PER_DB` = 9 (`Pool::raise_floor`). Sàn vẫn giữ khi `sql.json` hay hub nạp lại tuỳ chọn.

Lệnh chạy: `cargo run -p dl-agent --release --example channel_bench`, mặc định `150 10 20 3 163`, tức là:

- SQL giả lập 150 ms mỗi op, dao động ±20 %;
- 3 op tuần tự cho mỗi màn hình;
- RTT 163 ms (p50 của /health ở lần 3);
- hàng đợi FIFO giữ trần 8 op;
- 20 vòng.

| Kịch bản | p50 | p95 | Số lần chờ pool |
|---|---|---|---|
| 1 màn hình, trước (pool 4) | 600,7 | 602,7 | 0 |
| 1 màn hình, sau (pool 9) | 600,7 | 602,0 | 0 |
| 10 song song, trước (pool 4) | 1165,8 | 1353,4 | 386 |
| 10 song song, sau (pool 9) | 703,6 | 799,4 | 0 |

So với ngưỡng §8.1:

- 10 song song cho màn hình nặng: p95 799 ms, đạt ngưỡng ≤ 1,0 s trong bench.
- /reservations chạy đơn: không đổi, khoảng 602 ms, tức +396 so với ngưỡng +350. Phần này cần gộp op phía SaaS, nằm ngoài bản sửa này.

Vì đây là số đo mô phỏng, cần phát hành agent rồi chạy lại `scripts/latency-probe` trên SR để xác nhận.

## 12. Số đo lần 6 trước khi phát hành bản nới pool (RT-1162, 2026-12-08 14:09-14:17 GMT+7)

Cùng lệnh mục 8: `probe.mjs --samples 200 --gap 150` (5 lần khởi động bỏ đi, 200 mẫu tuần tự, một lượt 10 song song), iMac -> `azolo-demo-pms` -> dl-agent máy SR, agent đang chạy là bản trước thay đổi mục 11. Đăng nhập POS trả `401` (mã PIN trong bộ khoá cũ), nên chỉ đo được các route FO; `fo.hotelDate.get`, `pos.check.list`, `pos.menu.items` chưa có số lần này. Đơn vị ms, đầu-cuối.

| Route | n | p50 | p95 | p99 | Hơn `/health` p50 / p95 | 10 song song p50 / p95 |
|---|---|---|---|---|---|---|
| `/health` (không qua agent) | 200 | 40.8 | 49.3 | 51.5 | - | 153.5 / 164.1 |
| `fo.inhouse.list` (2 op, cache 5 s) | 200 | 79.2 | 92.3 | 170.4 | +38 / +43 | 197.2 / 280.9 |
| `frontdesk.today` (4 op, cache 5 s) | 200 | 83.0 | 130.2 | 248.2 | +42 / +81 | 189.6 / 271.8 |
| `dashboard.overview` (7 op, cache một phần) | 200 | 54.3 | 116.1 | 183.9 | +14 / +67 | 214.1 / 267.0 |
| `fo.reservation.list` (`/reservations`, 3 op, không cache) | 1 (dừng: mẫu > 5 s) | **15470** | - | - | +15430 | 92703 / 99314 (8 thành công, 2 lỗi `500 INTERNAL`) |

Đo lặp `/reservations` riêng (4 mẫu tuần tự, cách 1,5 s, không lượt song song để không dồn tải lên SR): 15884, 15149, 16047, 15160 ms; cả 4 đều `200`, cùng 10706 byte.

### 12.1 Thời gian nằm ở đâu

| Chặng | Số đo | Rút ra |
|---|---|---|
| Mạng iMac -> SaaS (`/health`) | p50 40.8, p95 49.3 (lần 3: 163.3 / 206.6) | Chặng mạng đã nhanh hơn ~120 ms so với lần 3; không phải nút thắt. |
| Mở kết nối/TLS phía gọi khi 10 song song | `/health` 10 song song p50 153.5 so với tuần tự 40.8 | ~110 ms là bắt tay TLS của 9 kết nối mới phía máy đo, có ở mọi route song song, không thuộc agent. |
| SaaS -> hub -> agent -> SQL -> về, op đọc nhỏ (cache 5 s trúng phần lớn) | +14 đến +42 ms p50, +43 đến +81 ms p95 trên `/health` | Đạt ngưỡng §8.1 (+80 ms op nhỏ, +150 ms màn 4-7 op). Kênh WebSocket giữ sẵn không thêm bắt tay mỗi lệnh. |
| Hàng đợi khi 10 song song, op nhỏ | `fo.inhouse.list` 10 song song p95 280.9 so với `/health` 164.1 | +117 ms p95; nằm trong ngưỡng 1,0 s. |
| `/reservations` | ~15,1-16,0 s mỗi lần, ổn định, `200` | Thời gian SQL/proc thật, không phải bị cắt ở `query_timeout` 15 s của pool lõi. (1) Agent đặt lại timeout trước mỗi câu lệnh bằng thời gian còn lại của op (`crates/dl-agent-ops/src/db.rs` `Conn::batch`/`call`/`query` gọi `timeout_for(ctx)` rồi `set_timeout`; ctx lấy `timeout_ms` của op ở `exec/mod.rs:412`), nên op `fo.reservation.list` (`timeout_ms` 30000, proc `rptReservMasterList`) chạy được tới 30 s; test `an_op_on_a_shared_pool_runs_past_the_pool_query_timeout_up_to_its_timeout_ms` khoá hành vi này. (2) Một op hết giờ hay lỗi không thể ra `200`: SaaS ném lỗi khi khung trả về không phải `applied` (`azolo-pms` `packages/control-plane/src/agent-channel/agent-runner.ts:253`, `:264`), map sang 504/502/409 (`errors.ts` `HTTP_STATUS`), và `apps/api/src/reservation/agent-fo-reads.ts:510-512` ném lại mọi lỗi trừ `RESULT_TOO_LARGE`. Cả 4 mẫu `200` cùng 10706 byte nghĩa là cả 3 op đều `applied`. Chưa rõ: ~15 s là proc chậm hay `reservationsMade` đọc lại tuần tự từng nửa khi gặp `RESULT_TOO_LARGE` (`agent-fo-reads.ts:507-531`); log `exec.op.timing` (`sql_ms`) trên máy SR sẽ trả lời. |
| `/reservations` 10 song song | p50 92,7 s, 2 lỗi 500 | Mỗi yêu cầu giữ một phiên pool ~15 s; pool `max` 4 nên 10 yêu cầu x 3 op xếp hàng nhiều đợt. |

Kết luận: so với lần 3, nút thắt không còn là kênh. Op nhỏ đã đạt ngưỡng; `/reservations` chậm vì SQL (hoặc bị cắt ở 15 s), không vì mạng, TLS hay đóng gói.

### 12.2 Thay đổi và mức lợi kỳ vọng

- Thay đổi: mục 11 (`Pool::raise_floor`, pool dùng chung rộng 9 phiên khi module ops mở). Bench mục 11 (`channel_bench 150 10 20 3 163`): 10 song song p50/p95 1165,8/1353,4 -> 703,6/799,4 ms, chờ pool 386 -> 0; một màn hình không đổi (600,7/602,7 -> 600,7/602,0).
- Kỳ vọng trên SR: 10 song song ở chế độ op ngắn (như lần 3) p95 giảm khoảng 40 % (bench), đủ dưới 1,0 s. Với `/reservations` hiện tại, 9 phiên cho phép 9 yêu cầu chạy cùng lúc, nên 10 song song kỳ vọng còn khoảng 2 lượt x 15 s thay vì 92 s nếu SQL Server không chậm thêm khi nhiều proc chạy cùng lúc; mỗi yêu cầu đơn vẫn ~15 s.
- Ngoài phạm vi bản này, cần quyết định riêng: (a) xem `exec.op.timing` trên SR cho `fo.reservation.list` để biết ~15 s nằm ở proc hay ở các lần đọc lại `RESULT_TOO_LARGE`; (b) sửa ở proc/khoảng ngày SaaS gửi (`fromDate`/`toDate`) hoặc gộp/song song hoá các lần đọc phía SaaS; (c) cập nhật PIN POS trong bộ khoá để đo lại route POS. Timeout op đã theo `timeout_ms` (không cần sửa pool).
- Sau khi phát hành: chạy lại đúng lệnh trên, so với bảng mục 12.

### 12.3 Nguyên nhân `/reservations` ~15 s (RT-1162, 2026-12-08 15:11-15:15 GMT+7)

Đo tách bằng tham số route (chỉ đọc, cùng tài khoản FO của probe, chỉ lấy số đếm và thời gian, không lưu dòng):

| Yêu cầu | Op chạy | 4 mẫu tuần tự (ms) |
|---|---|---|
| `/health` (20 mẫu) | - | p50 40.8, p95 43.7 |
| `/reservations?status=2` | `fo.hotelDate.get`, `fo.inhouse.list` | 141, 153, 162, 133 |
| `/reservations` | thêm `fo.reservation.list` (khung 92 ngày) | 15316, 15012, 15350, 15638 |
| `/reservations?page=2` | như trên | 15160, 15302, 16766, 15541 |

- Toàn bộ ~15 s nằm ở `fo.reservation.list` (`rptReservMasterList`); hai op còn lại cộng mạng ~100 ms trên `/health`.
- Khung 2026-08-25..2026-11-24 có `total` 20877 dòng; `status=2` (đang ở) 1417, nên ~19460 đặt phòng tạo trong 92 ngày (~211/ngày).
- Agent giới hạn mỗi tập kết quả 10 000 dòng và 7 MiB (`DEFAULT_MAX_ROWS_PER_SET`, `DEFAULT_MAX_RESULT_BYTES` ở `crates/dl-agent-ops/src/exec/mod.rs`; khung WebSocket tối đa 8 MiB). Quá giới hạn thì trả `RESULT_TOO_LARGE` sau khi proc đã chạy xong và đã đọc hết dòng (`dl_tds::Results` đệm cả kết quả trước `SetBuilder::read_sets`).
- SaaS (`azolo-pms` `apps/api/src/reservation/agent-fo-reads.ts` `reservationsMade`) gặp `RESULT_TOO_LARGE` thì đọc lại hai nửa, **tuần tự**, đệ quy. 92 ngày ~19,5k dòng: quá 10 000 dòng. Mỗi nửa 46 ngày ~9,7k dòng: dưới giới hạn dòng, nhưng ~32 cột tên dài nên khoảng 800 B/dòng, tức ~7,8 MB, quá 7 MiB. Vì vậy mỗi nửa lại tách thành 23 ngày (~4,9k dòng). Tổng cộng 7 lần chạy proc nối tiếp (1 + 2 + 4), đọc từ SQL ~58k dòng để trả 25 dòng. 15,3 s / 7 ≈ 2,2 s mỗi lần chạy proc.
- Phần chưa đo trực tiếp: số lần tách và `sql_ms` từng lần. Sau khi phát hành, mỗi yêu cầu `/reservations` sẽ ghi 7 dòng `exec.op.timing` `op=fo.reservation.list` (3 dòng kết thúc bằng `RESULT_TOO_LARGE`). Đó là cách xác nhận.

Kết luận: nguyên nhân nằm ở cách SaaS đọc (kéo cả khung 92 ngày rồi lọc và phân trang trong bộ nhớ, tách nửa tuần tự), không ở kênh hay pool. Không có thay đổi phía agent nào đưa route này về `/health` + 350 ms: nới giới hạn dòng hay byte vẫn phải chạy proc trên ~19,5k dòng (≥ 2 s), còn khung 8 MiB là giới hạn giao thức.

Đề xuất (chờ chủ dự án quyết, xếp theo khuyến nghị):

1. **Phân trang phía SQL** (khuyến nghị): op select mới trên `Folio` (lọc trạng thái, ngày đến/đi, tên, `ORDER BY` ngày đến + số folio, `OFFSET/FETCH` + `COUNT`), SaaS gọi op này cho `/reservations` thay cho `rptReservMasterList`. Mỗi trang 1 lần chạy, vài chục ms SQL; đây là cách duy nhất đạt +350 ms. Cần sửa cả agent (registry op) lẫn SaaS.
2. Tạm thời phía SaaS: đọc khung bằng các mảnh 23 ngày **song song** ngay từ đầu (nhớ cỡ mảnh theo tenant), cộng cache 5 s như các màn khác. Ước tính 4 lần chạy song song ≈ 1 lần chạy proc (~2-3 s, pool 9 sau bản này). Nhanh hơn ~5 lần nhưng chưa đạt ngưỡng.
3. Thu hẹp khung mặc định (ví dụ 30 ngày gần nhất, cho phép chọn thêm) để 1 lần chạy đủ. Ước tính ~2 s, thay đổi hành vi màn hình.
