namespace MM.PdaOrder.Sync.Contracts.Wire;

/// <summary>
/// <c>dbo.Para</c> names the cloud never writes (ADR 0154): sequence counters <c>GetRVCSeqNumber</c> and the POS bump (<c>Last*</c>),
/// the business date (<c>Cur*</c>), bill numbering, the member/AR database wiring, training mode and the switches the
/// order batches of ADR 0100 read. Shared by the cloud (an early 403) and the agent (the final check); the Rust agent keeps the same lists in <c>commands/master/outlet_params.rs</c>.
/// RT-1557 S018 (ADR 0198): the Front Office interface switch (<c>InterfaceType</c>, <c>InterfaceDB</c>) is no longer protected: only an admin
/// writes it (<see cref="AdminOnly"/>), and only with a value <see cref="ValueProblem"/> accepts.
/// </summary>
public static class OutletParams
{
    private static readonly string[] Prefixes = ["Last", "Cur", "BillNo"];

    private static readonly HashSet<string> Names = new(StringComparer.OrdinalIgnoreCase)
    {
        "MBRDatabase", "ARDatabase", "CityLedgerFolio", "PostToSmileEnabled", "ARNotPostToDB",
        "TrainingMode", "gTrainingMode", "MemberControl",
        "OrderPrintByMenu", "GroupChkTrn", "OrderByCourse", "qrCodeNeedConfirmOrder",
    };

    private static readonly HashSet<string> AdminOnly = new(StringComparer.OrdinalIgnoreCase)
    {
        "InterfaceType", "InterfaceDB",
    };

    public static bool IsProtected(string paraName) =>
        Names.Contains(paraName) || Prefixes.Any(p => paraName.StartsWith(p, StringComparison.OrdinalIgnoreCase));

    /// <summary>The name only an admin may write (the FO interface switch, ADR 0198).</summary>
    public static bool IsAdminOnly(string paraName) => AdminOnly.Contains(paraName);

    /// <summary>
    /// Why <paramref name="value"/> is not usable for <paramref name="paraName"/>, or null. <c>InterfaceDB</c> is empty (interface off) or a
    /// database name of <c>[A-Za-z0-9_]</c> of at most 128 (the rule the close applies before it posts); <c>InterfaceType</c> is empty or 0..9.
    /// </summary>
    public static string? ValueProblem(string paraName, string? value)
    {
        var v = (value ?? "").Trim();
        if (string.Equals(paraName, "InterfaceDB", StringComparison.OrdinalIgnoreCase))
            return v.Length <= 128 && v.All(c => char.IsAsciiLetterOrDigit(c) || c == '_')
                ? null : "InterfaceDB must be empty or a database name of letters, digits and _ (at most 128)";
        if (string.Equals(paraName, "InterfaceType", StringComparison.OrdinalIgnoreCase))
            return v.Length == 0 || (v.Length == 1 && char.IsAsciiDigit(v[0])) ? null : "InterfaceType must be empty or a number from 0 to 9";
        return null;
    }

    /// <summary>The write switches the FO posting of the close on (`InterfaceType` = 1, the gate PostToSmile reads; RT-1557 S024).</summary>
    public static bool TurnsInterfaceOn(string paraName, string? value) =>
        string.Equals(paraName, "InterfaceType", StringComparison.OrdinalIgnoreCase) && (value ?? "").Trim() == "1";
}
