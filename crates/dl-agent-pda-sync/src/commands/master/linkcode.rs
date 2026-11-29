//! The FO posting links of POS WIN (RT-1557, ADR 0186): the rows `PostToSmile` joins to book a
//! bill into SMILE_FO. Update only: a missing link is reported by the cloud's go-live check and
//! added at the store until the vendor's full row shape is verified.

use super::MasterEntity;
use super::column::MasterColumn;
use super::entities::ITEM_CLASS;
use super::key::MasterKeyColumn;

/// `rvc_link_code` -> `dbo.RVCLinkCode`: the FO account code (at least 100, `PostToSmile`
/// refuses a lower one), folio and sub-account of one outlet, meal period and link item (the
/// item class for `LinkType` 0). Key text `rvc:meal:item`, the capture key of the table.
pub const RVC_LINK_CODE: MasterEntity = MasterEntity {
    wire: "rvc_link_code",
    table: "RVCLinkCode",
    key: &[
        MasterKeyColumn::outlet("RVC"),
        MasterKeyColumn::int("MealPeriod").named("Meal"),
        MasterKeyColumn::str("LinkItem", 20),
    ],
    writable: &[
        MasterColumn::int("LinkCode", 100, 999_999_999),
        MasterColumn::text("LinkFolio", 20),
        MasterColumn::text("SubAccNo", 20),
    ],
    update_sql: concat!(
        "UPDATE dbo.RVCLinkCode SET LinkCode = COALESCE(@LinkCode, LinkCode), LinkFolio = COALESCE(@LinkFolio, LinkFolio), ",
        "SubAccNo = COALESCE(@SubAccNo, SubAccNo) WHERE RVC = @Rvc AND MealPeriod = @Meal AND LinkItem = @Key;"
    ),
    keeps_missing: true,
    ..ITEM_CLASS
};

/// `trn_link` -> `dbo.TrnLinkByRVC`: the FO transaction a POS payment or charge code books to
/// (`PostToSmile` link lines, room charge). LinkCode from 100 as for `RVCLinkCode`; the tax code
/// is posted cut to 10 characters, so longer is refused. Update only (RT-1557 S020).
pub const TRN_LINK: MasterEntity = MasterEntity {
    wire: "trn_link",
    table: "TrnLinkByRVC",
    key: &[
        MasterKeyColumn::outlet("RVC"),
        MasterKeyColumn::int("TrnCode").named("TrnCode"),
        MasterKeyColumn::int("TrnSubCode"),
    ],
    writable: &[
        MasterColumn::int("LinkCode", 100, 999_999_999),
        MasterColumn::text("LinkFolio", 20),
        MasterColumn::text("LinkSrcCode", 10),
        MasterColumn::text("LinkSTaxCode", 10),
        MasterColumn::text("LinkTaxCode", 10),
    ],
    update_sql: concat!(
        "UPDATE dbo.TrnLinkByRVC SET LinkCode = COALESCE(@LinkCode, LinkCode), LinkFolio = COALESCE(@LinkFolio, LinkFolio), ",
        "LinkSrcCode = COALESCE(@LinkSrcCode, LinkSrcCode), LinkSTaxCode = COALESCE(@LinkSTaxCode, LinkSTaxCode), ",
        "LinkTaxCode = COALESCE(@LinkTaxCode, LinkTaxCode) WHERE RVC = @Rvc AND TrnCode = @TrnCode AND TrnSubCode = @Key;"
    ),
    keeps_missing: true,
    ..ITEM_CLASS
};

/// `discount_detail_link` -> `dbo.DiscountDtl`: the FO link (`PostToSmile` books a discount line to
/// LinkCode, from 100) and the BO accounts of a discount per outlet, meal period, discount code
/// and item class. The discount % stays with the POS. Update only (RT-1557 S021).
pub const DISCOUNT_DETAIL_LINK: MasterEntity = MasterEntity {
    wire: "discount_detail_link",
    table: "DiscountDtl",
    key: &[
        MasterKeyColumn::outlet("RVC"),
        MasterKeyColumn::int("MealPeriod").named("Meal"),
        MasterKeyColumn::str("DscCode", 20).named("Dsc"),
        MasterKeyColumn::int("ClsCode"),
    ],
    writable: &[
        MasterColumn::int("LinkCode", 100, 999_999_999),
        MasterColumn::text("LinkFolio", 20),
        MasterColumn::text("AccountCode", 20),
        MasterColumn::text("SrcAccount", 20),
        MasterColumn::text("STaxAccount", 20),
        MasterColumn::text("TaxAccount", 20),
    ],
    update_sql: concat!(
        "UPDATE dbo.DiscountDtl SET LinkCode = COALESCE(@LinkCode, LinkCode), LinkFolio = COALESCE(@LinkFolio, LinkFolio), ",
        "AccountCode = COALESCE(@AccountCode, AccountCode), SrcAccount = COALESCE(@SrcAccount, SrcAccount), ",
        "STaxAccount = COALESCE(@STaxAccount, STaxAccount), TaxAccount = COALESCE(@TaxAccount, TaxAccount) ",
        "WHERE RVC = @Rvc AND MealPeriod = @Meal AND DscCode = @Dsc AND ClsCode = @Key;"
    ),
    keeps_missing: true,
    ..ITEM_CLASS
};

const ACC_LINKS: &[MasterColumn] = &[
    MasterColumn::text("PreAccLink", 10),
    MasterColumn::text("MidAccLink", 10),
    MasterColumn::text("PostAccLink", 10),
];

/// `CCardDef` / `CurrencyDef`: `PostToSmile` books the tender to `MidAccLink` as the FO link
/// number (refused below 100), `PostAccLink` is the folio (RT-1557, ADR 0199).
const TENDER_ACC_LINKS: &[MasterColumn] = &[
    MasterColumn::text("PreAccLink", 10),
    MasterColumn::link("MidAccLink", 10),
    MasterColumn::text("PostAccLink", 10),
];

/// `tax_class_link` -> `dbo.TaxClassDef`: the FO links of a VAT class (`PostToSmile` books VAT to
/// `PreAccLink`). The rate stays with `tax_class`. Update only (RT-1557 S022).
pub const TAX_CLASS_LINK: MasterEntity = MasterEntity {
    wire: "tax_class_link",
    table: "TaxClassDef",
    key: &[MasterKeyColumn::int("TaxCode")],
    writable: ACC_LINKS,
    update_sql: concat!(
        "UPDATE dbo.TaxClassDef SET PreAccLink = COALESCE(@PreAccLink, PreAccLink), MidAccLink = COALESCE(@MidAccLink, MidAccLink), ",
        "PostAccLink = COALESCE(@PostAccLink, PostAccLink) WHERE TaxCode = @Key;"
    ),
    keeps_missing: true,
    ..ITEM_CLASS
};

/// `special_tax_link` -> `dbo.STaxDef`: the FO link code of a special tax. The rate stays
/// with `special_tax`. Update only (RT-1557 S022).
pub const SPECIAL_TAX_LINK: MasterEntity = MasterEntity {
    wire: "special_tax_link",
    table: "STaxDef",
    key: &[MasterKeyColumn::int("STaxCode")],
    writable: &[MasterColumn::text("LinkCode", 10)],
    update_sql: "UPDATE dbo.STaxDef SET LinkCode = COALESCE(@LinkCode, LinkCode) WHERE STaxCode = @Key;",
    keeps_missing: true,
    ..ITEM_CLASS
};

/// `surcharge_link` -> `dbo.SurChgDef`: the FO links of a service charge class (`PostToSmile`
/// books it to `PreAccLink`). The rate and rules stay with the store. Update only (RT-1557 S022).
pub const SURCHARGE_LINK: MasterEntity = MasterEntity {
    wire: "surcharge_link",
    table: "SurChgDef",
    key: &[MasterKeyColumn::int("SurChgCode")],
    writable: ACC_LINKS,
    update_sql: concat!(
        "UPDATE dbo.SurChgDef SET PreAccLink = COALESCE(@PreAccLink, PreAccLink), MidAccLink = COALESCE(@MidAccLink, MidAccLink), ",
        "PostAccLink = COALESCE(@PostAccLink, PostAccLink) WHERE SurChgCode = @Key;"
    ),
    keeps_missing: true,
    ..ITEM_CLASS
};

/// `item_class_link` -> `dbo.IClassDef`: the Pre/Mid/PostAccLink of an item class, store master
/// data only: `PostToSmile` never reads them (the revenue goes to `RVCLinkCode`, the tax, service
/// and special tax to the class's `TaxClassDef` / `SurChgDef` / `STaxDef` rows; RT-1557 S023c,
/// ADR 0203). The name stays with `item_class`. Update only (RT-1557 S023).
pub const ITEM_CLASS_LINK: MasterEntity = MasterEntity {
    wire: "item_class_link",
    table: "IClassDef",
    key: &[MasterKeyColumn::int("ClsCode")],
    writable: ACC_LINKS,
    update_sql: concat!(
        "UPDATE dbo.IClassDef SET PreAccLink = COALESCE(@PreAccLink, PreAccLink), MidAccLink = COALESCE(@MidAccLink, MidAccLink), ",
        "PostAccLink = COALESCE(@PostAccLink, PostAccLink), LastChangeTime = GETDATE() WHERE ClsCode = @Key;"
    ),
    keeps_missing: true,
    ..ITEM_CLASS
};

/// `currency_link` -> `dbo.CurrencyDef`: the FO links of a currency per outlet (key text
/// `rvc:CrCode`, a NULL outlet reads as 0). The exchange rate stays with `currency`. Update
/// only (RT-1557 S023).
pub const CURRENCY_LINK: MasterEntity = MasterEntity {
    wire: "currency_link",
    table: "CurrencyDef",
    key: &[
        MasterKeyColumn::outlet_null_as_zero("RVC"),
        MasterKeyColumn::int("CrCode"),
    ],
    writable: TENDER_ACC_LINKS,
    update_sql: concat!(
        "UPDATE dbo.CurrencyDef SET PreAccLink = COALESCE(@PreAccLink, PreAccLink), MidAccLink = COALESCE(@MidAccLink, MidAccLink), ",
        "PostAccLink = COALESCE(@PostAccLink, PostAccLink) WHERE ISNULL(RVC, 0) = @Rvc AND CrCode = @Key;"
    ),
    keeps_missing: true,
    ..ITEM_CLASS
};

/// `payment_mode_link` -> `dbo.PaymentMode`: the FO interface fields of a payment mode (RT-1557
/// S018): `Interface` (non-zero = the close posts to the Front Office), `IntFolio` (the folio
/// when no other is found), the tender `TrnCode`/`TrnSub`, the `Void*` flags and the
/// `ZeroPayment` code. The name stays with `payment_mode`. Update only.
pub const PAYMENT_MODE_LINK: MasterEntity = MasterEntity {
    wire: "payment_mode_link",
    table: "PaymentMode",
    key: &[MasterKeyColumn::int("PNo")],
    writable: &[
        MasterColumn::int("Interface", 0, 99),
        MasterColumn::text("IntFolio", 50),
        MasterColumn::int("TrnCode", 0, 99_999),
        MasterColumn::int("TrnSub", 0, 9_999),
        MasterColumn::int("VoidTax", 0, 1),
        MasterColumn::int("VoidSTax", 0, 1),
        MasterColumn::int("VoidSrc", 0, 1),
        MasterColumn::int("ZeroPayment", 0, 99_999),
    ],
    update_sql: concat!(
        "UPDATE dbo.PaymentMode SET Interface = COALESCE(@Interface, Interface), IntFolio = COALESCE(@IntFolio, IntFolio), ",
        "TrnCode = COALESCE(@TrnCode, TrnCode), TrnSub = COALESCE(@TrnSub, TrnSub), VoidTax = COALESCE(@VoidTax, VoidTax), ",
        "VoidSTax = COALESCE(@VoidSTax, VoidSTax), VoidSrc = COALESCE(@VoidSrc, VoidSrc), ",
        "ZeroPayment = COALESCE(@ZeroPayment, ZeroPayment) WHERE PNo = @Key;"
    ),
    keeps_missing: true,
    ..ITEM_CLASS
};

/// `card_type_link` -> `dbo.CCardDef`: the FO links of a card type (`PostToSmile` books a card
/// tender to `MidAccLink` / `PostAccLink`). Key `CCardNo` is the card type number, not a card
/// number. Update only (RT-1557 S023).
pub const CARD_TYPE_LINK: MasterEntity = MasterEntity {
    wire: "card_type_link",
    table: "CCardDef",
    key: &[MasterKeyColumn::int("CCardNo")],
    writable: TENDER_ACC_LINKS,
    update_sql: concat!(
        "UPDATE dbo.CCardDef SET PreAccLink = COALESCE(@PreAccLink, PreAccLink), MidAccLink = COALESCE(@MidAccLink, MidAccLink), ",
        "PostAccLink = COALESCE(@PostAccLink, PostAccLink) WHERE CCardNo = @Key;"
    ),
    keeps_missing: true,
    ..ITEM_CLASS
};
