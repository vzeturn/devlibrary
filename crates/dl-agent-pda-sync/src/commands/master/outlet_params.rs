//! The `dbo.Para` names the cloud never writes (ADR 0152): a verbatim copy of
//! `src/MM.PdaOrder.Sync.Contracts/Wire/OutletParams.cs` (sequence counters and the POS bump
//! `Last*`, the business date `Cur*`, bill numbering, the interface/member/AR database wiring,
//! training mode and the switches the order batches of ADR 0100 read). A test pins this copy
//! against the .NET file; change both together.

/// Name prefixes that are never written (`OutletParams.Prefixes`), compared ignoring ASCII case.
pub const PREFIXES: &[&str] = &["Last", "Cur", "BillNo"];

/// Names that are never written (`OutletParams.Names`), compared ignoring ASCII case.
pub const NAMES: &[&str] = &[
    "MBRDatabase",
    "ARDatabase",
    "CityLedgerFolio",
    "PostToSmileEnabled",
    "ARNotPostToDB",
    "TrainingMode",
    "gTrainingMode",
    "MemberControl",
    "OrderPrintByMenu",
    "GroupChkTrn",
    "OrderByCourse",
    "qrCodeNeedConfirmOrder",
];

/// The Front Office interface switch of an outlet (RT-1557 S018, ADR 0198): written only by an
/// admin (the cloud checks the role) and only with a value `PostToSmile` can use
/// (`OutletParams.AdminOnly`). No longer protected.
pub const ADMIN_ONLY: &[&str] = &["InterfaceType", "InterfaceDB"];

/// The parameter entities whose second key part is `ParaName`.
const PARAM_WIRES: &[&str] = &["outlet_param", "global_param", "workstation_param"];

/// `OutletParams.ValueProblem`: why `ParaStr` of an interface parameter is not usable, or
/// `None`. `InterfaceDB` is empty (interface off) or a database name of `[A-Za-z0-9_]` (at
/// most 128, the rule the close applies before it posts); `InterfaceType` is empty or a
/// number from 0 to 9.
pub fn value_problem(
    entity: &super::MasterEntity,
    key: &super::MasterKey,
    values: &[(&str, &str)],
) -> Option<String> {
    if !PARAM_WIRES.contains(&entity.wire) {
        return None;
    }
    let name = key.str(1)?;
    let value = values
        .iter()
        .find(|(c, _)| c.eq_ignore_ascii_case("ParaStr"))?
        .1
        .trim();
    para_value_problem(name, value)
}

/// The rule of [`value_problem`] on one name and value.
pub fn para_value_problem(name: &str, value: &str) -> Option<String> {
    if name.eq_ignore_ascii_case("InterfaceDB") {
        let ok = value.len() <= 128
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_');
        return (!ok).then(|| "InterfaceDB must be empty or a database name of letters, digits and _ (at most 128)".to_owned());
    }
    if name.eq_ignore_ascii_case("InterfaceType") {
        let ok = value.is_empty() || (value.len() == 1 && value.as_bytes()[0].is_ascii_digit());
        return (!ok).then(|| "InterfaceType must be empty or a number from 0 to 9".to_owned());
    }
    None
}

/// `OutletParams.IsProtected`: the name is listed or starts with a listed prefix.
pub fn is_protected(para_name: &str) -> bool {
    NAMES.iter().any(|n| n.eq_ignore_ascii_case(para_name))
        || PREFIXES.iter().any(|p| {
            para_name
                .get(..p.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(p))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOTNET: &str = include_str!("../../../testdata/cs/Wire/OutletParams.cs.txt");

    /// The quoted strings between `open` and the next `;` of the .NET source.
    fn quoted_after(open: &str) -> Vec<String> {
        let start = DOTNET.find(open).expect(open) + open.len();
        let body = &DOTNET[start..];
        let body = &body[..body.find(';').unwrap()];
        body.split('"')
            .skip(1)
            .step_by(2)
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn the_list_is_the_dotnet_list() {
        assert_eq!(quoted_after("Prefixes ="), PREFIXES);
        assert_eq!(quoted_after("Names = new"), NAMES);
    }

    #[test]
    fn the_admin_only_list_is_the_dotnet_list() {
        assert_eq!(quoted_after("AdminOnly = new"), ADMIN_ONLY);
    }

    #[test]
    fn interface_values_are_checked() {
        for (name, value) in [
            ("InterfaceDB", ""),
            ("InterfaceDB", "SMILE_FO"),
            ("interfacedb", "Fo2"),
            ("InterfaceType", ""),
            ("InterfaceType", "1"),
            ("TipPercent", "x;y"),
        ] {
            assert!(para_value_problem(name, value).is_none(), "{name}={value}");
        }
        for (name, value) in [
            ("InterfaceDB", "SMILE FO"),
            ("InterfaceDB", "x];DROP"),
            ("InterfaceDB", "a.b"),
            ("InterfaceType", "10"),
            ("InterfaceType", "a"),
        ] {
            assert!(para_value_problem(name, value).is_some(), "{name}={value}");
        }
        assert!(para_value_problem("InterfaceDB", &"a".repeat(129)).is_some());
    }

    #[test]
    fn names_and_prefixes_match_ignoring_case() {
        for name in [
            "LastCheck",
            "lasttrn",
            "CurDate",
            "BillNoLength",
            "TrainingMode",
        ] {
            assert!(is_protected(name), "{name}");
        }
        for name in [
            "TipPercent",
            "Las",
            "Interface",
            "ạLast",
            "InterfaceDB",
            "InterfaceType",
        ] {
            assert!(!is_protected(name), "{name}");
        }
    }
}
