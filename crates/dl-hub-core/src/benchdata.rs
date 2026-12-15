//! RT-3590: the generated data block of the bench script (RT-0164): PowerShell literals for the
//! hub, tenant, steps and SQL fixups, byte-identical to the `benchData` TypeScript it replaced.
//!
//! Frame (all text): hub, label, tenant, site, expires_at, code, flags (`rl sp sg` as 0/1), the counts `dbs,names,create,steps,fixups`, then one argument holding the items in that
//! order, joined by U+0001 (the schema refuses control characters in every value). A step is setup, argument count, arguments, env count, key/value pairs; a fixup is
//! `1name` (or `0` when unnamed), database, url, sha256, inline SQL.

/// The three process-name patterns of `benchLegacy.ts` as PowerShell assignments; the golden pins them to the TS constants.
const PATTERNS: [&str; 3] = [
    r####"$LegacyPattern = 'mmei|e-?invoice|smile ?pms|smile ?hl|mm\.arrival|mm\.membership|arrival\.agent|membership\.agent|srbackup|pda ?sync'"####,
    r####"$SqlServicePattern = '^(mssql|sqlagent|sqlserveragent|sqlbrowser|sqlwriter|sqltelemetry|ssistelemetry|ssastelemetry|msolap|mssqlserverolapservice|mssqlfdlauncher|reportserver|sqlserverreportingservices|msdtsserver)'"####,
    r####"$SqlBinaryPattern = '\\microsoft sql server\\|sqlservr\.exe|sqlagent\.exe|sqlbrowser\.exe|sqlwriter\.exe'"####,
];

/// A PowerShell single-quoted literal; ASCII and typographic quotes PowerShell honours are doubled.
fn quote(v: &str) -> String {
    let is_q = |c: char| matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}');
    let mut o = String::with_capacity(v.len() + 8);
    o.push('\'');
    let mut from = 0;
    for (i, c) in v.char_indices().filter(|&(_, c)| is_q(c)) {
        let end = i + c.len_utf8();
        o.push_str(&v[from..end]);
        o.push(c);
        from = end;
    }
    o.push_str(&v[from..]);
    o.push('\'');
    o
}

fn array(items: &[String]) -> String {
    if items.is_empty() {
        return "@()".into();
    }
    let q: Vec<String> = items.iter().map(|i| quote(i)).collect();
    format!("@({})", q.join(", "))
}

/// Standard base64 with padding (`toBase64` of the host).
fn base64(b: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut o = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= c.len() {
                o.push(char::from(T[(n >> (18 - 6 * i) & 63) as usize]));
            } else {
                o.push('=');
            }
        }
    }
    o
}

/// `yyyy-MM-dd HH:mm UTC` of unix seconds (civil-from-days, proleptic Gregorian).
fn expires(secs: f64) -> String {
    let s = secs.floor() as i64;
    let (days, rem) = (s.div_euclid(86_400), s.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02} UTC",
        rem / 3600,
        rem % 3600 / 60
    )
}

/// Sequential reader over the frame's item arguments.
struct Items<'a>(std::slice::Iter<'a, String>);

impl Items<'_> {
    fn text(&mut self) -> &str {
        self.0.next().map_or("", String::as_str)
    }
    fn count(&mut self) -> usize {
        self.text().parse().unwrap_or(0)
    }
    fn list(&mut self, n: usize) -> Vec<String> {
        (0..n).map(|_| self.text().to_owned()).collect()
    }
}

/// The data block for the frame arguments `a` (see the module doc); empty when the frame is short.
pub fn data(a: &[String]) -> String {
    if a.len() < 8 {
        return String::new();
    }
    let flag = |i: usize| {
        if a[6].as_bytes().get(i) == Some(&b'1') {
            "$true"
        } else {
            "$false"
        }
    };
    let counts: Vec<usize> = a[7].split(',').map(|n| n.parse().unwrap_or(0)).collect();
    let n = |i: usize| counts.get(i).copied().unwrap_or(0);
    let parts: Vec<String> = a[8].split('\u{1}').map(str::to_owned).collect();
    let mut it = Items(parts.iter());
    let dbs = it.list(n(0));
    let names = it.list(n(1));
    let create = it.list(n(2));
    let mut steps = Vec::new();
    for _ in 0..n(3) {
        let setup = it.text().to_owned();
        let argc = it.count();
        let argv = it.list(argc);
        let envc = it.count();
        let env: Vec<String> = (0..envc)
            .map(|_| {
                let k = quote(it.text());
                format!("{k} = {}", quote(it.text()))
            })
            .collect();
        steps.push(format!(
            "  @{{ Setup = {}; Argv = {}; Env = @{{ {} }} }}",
            quote(&setup),
            array(&argv),
            env.join("; ")
        ));
    }
    let mut fixups = Vec::new();
    for i in 0..n(4) {
        let named = it.text().to_owned();
        let name = match named.strip_prefix('1') {
            Some(n) => n.to_owned(),
            None => format!("fixup {}", i + 1),
        };
        let (db, url, sha) = (
            it.text().to_owned(),
            it.text().to_owned(),
            it.text().to_owned(),
        );
        let sql64 = base64(it.text().as_bytes());
        fixups.push(format!(
            "  @{{ Name = {}; Database = {}; Url = {}; Sha256 = {}; Sql64 = {} }}",
            quote(&name),
            quote(&db),
            quote(&url),
            quote(&sha),
            quote(&sql64)
        ));
    }
    [
        format!("$Hub = {}", quote(&a[0])),
        format!("$Label = {}", quote(&a[1])),
        format!("$Tenant = {}", quote(&a[2])),
        format!("$Site = {}", quote(&a[3])),
        format!(
            "$Expires = {}",
            quote(&expires(a[4].parse().unwrap_or(0.0)))
        ),
        format!("$Code = {}", quote(&a[5])),
        format!("$SqlDatabases = {}", array(&dbs)),
        format!("$SqlNames = {}", array(&names)),
        format!("$SqlGrantCreate = {}", array(&create)),
        format!("$Steps = @(\n{}\n)", steps.join(",\n")),
        format!("$Fixups = @(\n{}\n)", fixups.join(",\n")),
        format!("$SqlParts = {}", flag(1)),
        format!("$RemoveLegacy = {}", flag(0)),
        format!("$SqlGrantService = {}", flag(2)),
        PATTERNS[0].to_owned(),
        PATTERNS[1].to_owned(),
        PATTERNS[2].to_owned(),
    ]
    .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting_base64_and_dates() {
        assert_eq!(
            quote("it's \u{2018}x\u{2019}"),
            "'it''s \u{2018}\u{2018}x\u{2019}\u{2019}'"
        );
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"a"), "YQ==");
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(base64(b"abc"), "YWJj");
        assert_eq!(expires(1_800_000_000.0), "2027-01-15 08:00 UTC");
        assert_eq!(expires(0.0), "1970-01-01 00:00 UTC");
        assert_eq!(expires(951_782_400.0), "2000-02-29 00:00 UTC");
        assert_eq!(expires(-1.0), "1969-12-31 23:59 UTC");
    }

    #[test]
    fn short_frame_is_empty() {
        assert_eq!(data(&[]), "");
    }
}
