//! A read-only text query for the sender diagnostic ([`crate::diag`]): every column of every
//! row of the first result set comes back as text ("" for NULL). The statements are fixed
//! SELECTs; host strings only ever travel as bound parameters.

use std::time::Duration;

use dl_tds::Param;

use super::{Sql, err};

impl Sql {
    /// Runs `query` on the database of `source` (`FO` | `POS`) with the text parameters
    /// `args` (name without `@`, value) and returns the rows of its first result set.
    /// Columns must already be character types (or CAST by the statement).
    ///
    /// # Errors
    /// SQL failures, with the statement's purpose in front.
    pub fn query_text(
        &self,
        source: &str,
        query: &str,
        args: &[(&str, &str)],
        timeout: Duration,
    ) -> Result<Vec<Vec<String>>, String> {
        let params: Vec<Param> = args.iter().map(|(n, v)| Param::new(n, *v)).collect();
        let ctx = format!("agent: diagnostic query ({source})");
        let rs = self
            .conn(source)
            .with(timeout, |c| c.query(query, &params))
            .map_err(|e| err(&ctx, e))?;
        let Some(set) = rs.sets().first() else {
            return Ok(Vec::new());
        };
        set.rows()
            .iter()
            .map(|r| {
                (0..r.len())
                    .map(|i| {
                        r.get::<Option<String>>(i)
                            .map(Option::unwrap_or_default)
                            .map_err(|e| err(&ctx, e))
                    })
                    .collect()
            })
            .collect()
    }
}
