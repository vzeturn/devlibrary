//! RT-2198: an FO bill whose header result set is empty (FO:94780 on a live store) must
//! not become an invoice with an empty header; the collector skips it and logs.

use dl_agent_einvoice::config::Rules;
use dl_agent_einvoice::fo::{self, FoLineRow, FoRows, NO_HEADER};
use dl_agent_einvoice::pos::PosError;

#[test]
fn empty_header_is_not_collected() {
    let rows = FoRows {
        lines: vec![FoLineRow::default()],
        ..FoRows::default()
    };
    let mut fetch = |_: &str| -> Result<_, PosError> { Err(PosError::Invalid("none".into())) };
    let got = fo::collect("94780", &rows, &Rules::default(), &mut fetch);
    assert_eq!(got.err().as_deref(), Some(NO_HEADER));
}
