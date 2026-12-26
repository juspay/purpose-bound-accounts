//! Where a withdrawal pays out, as its caller describes it: a bank account
//! (an IFSC and a masked account number) and/or a VPA. PBA stores it for
//! reconciliation and never interprets it; the caller moves the real money.

use std::fmt;

use crate::domain::banking::Ifsc;

/// The longest masked account number accepted.
const MAX_ACCOUNT_MASKED_CHARS: usize = 20;
/// The longest VPA accepted.
const MAX_VPA_CHARS: usize = 255;

/// Where a withdrawal pays out. Every part is optional; an empty destination
/// records nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Destination {
    pub ifsc: Option<Ifsc>,
    /// The bank account number, masked by the caller.
    pub account_masked: Option<String>,
    pub vpa: Option<String>,
}

impl Destination {
    /// Validates the three optional request fields; the error names the field
    /// at fault. A blank field counts as not given. The IFSC must be well
    /// formed, and it goes with a masked account number: both or neither. The
    /// masked account number is at most 20 characters. A VPA is a name and a
    /// handle joined by one `@`, at most 255 characters, and may come with a
    /// bank account.
    pub fn parse(
        ifsc: Option<&str>,
        account_masked: Option<&str>,
        vpa: Option<&str>,
    ) -> Result<Self, String> {
        let ifsc = given(ifsc)
            .map(|ifsc| Ifsc::parse(ifsc).map_err(|e| format!("destination_ifsc: {e}")))
            .transpose()?;
        let account_masked = given(account_masked).map(account_masked_of).transpose()?;
        if ifsc.is_some() != account_masked.is_some() {
            return Err(
                "destination_ifsc and destination_account_masked go together: \
                        give both or neither"
                    .to_string(),
            );
        }
        let vpa = given(vpa).map(vpa_of).transpose()?;
        Ok(Self {
            ifsc,
            account_masked,
            vpa,
        })
    }

    /// No destination was given.
    pub fn is_empty(&self) -> bool {
        self.ifsc.is_none() && self.account_masked.is_none() && self.vpa.is_none()
    }

    pub fn ifsc_str(&self) -> Option<&str> {
        self.ifsc.as_ref().map(Ifsc::as_str)
    }
}

/// The parts given, joined by ` · `: `HDFC0001234 · XXXXXX1234`. An empty
/// destination writes nothing.
impl fmt::Display for Destination {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut parts = [
            self.ifsc_str(),
            self.account_masked.as_deref(),
            self.vpa.as_deref(),
        ]
        .into_iter()
        .flatten();
        if let Some(first) = parts.next() {
            f.write_str(first)?;
            parts.try_for_each(|part| write!(f, " · {part}"))?;
        }
        Ok(())
    }
}

/// A field the caller filled in, trimmed; `None` when absent or blank.
fn given(field: Option<&str>) -> Option<&str> {
    field.map(str::trim).filter(|f| !f.is_empty())
}

fn account_masked_of(account: &str) -> Result<String, String> {
    if account.chars().count() > MAX_ACCOUNT_MASKED_CHARS {
        return Err(format!(
            "destination_account_masked must be at most {MAX_ACCOUNT_MASKED_CHARS} characters"
        ));
    }
    Ok(account.to_string())
}

fn vpa_of(vpa: &str) -> Result<String, String> {
    let well_formed = matches!(
        vpa.split_once('@'),
        Some((name, handle)) if !name.is_empty() && !handle.is_empty() && !handle.contains('@')
    );
    if !well_formed || vpa.chars().count() > MAX_VPA_CHARS {
        return Err(format!(
            "destination_vpa must be a name and a handle joined by one @, \
             at most {MAX_VPA_CHARS} characters"
        ));
    }
    Ok(vpa.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(result: Result<Destination, String>) -> String {
        match result {
            Err(message) => message,
            Ok(d) => panic!("expected the destination to be refused, got {d:?}"),
        }
    }

    #[test]
    fn no_destination_is_empty() {
        let d = Destination::parse(None, None, None).unwrap();
        assert!(d.is_empty());
        assert_eq!(d, Destination::default());
    }

    #[test]
    fn blank_fields_count_as_not_given() {
        assert!(Destination::parse(Some(" "), Some(""), Some("  "))
            .unwrap()
            .is_empty());
    }

    #[test]
    fn a_bank_account_is_an_ifsc_and_a_masked_account_number() {
        let d = Destination::parse(Some(" HDFC0001234 "), Some(" XXXXXX1234 "), None).unwrap();
        assert_eq!(d.ifsc_str(), Some("HDFC0001234"));
        assert_eq!(d.account_masked.as_deref(), Some("XXXXXX1234"));
        assert_eq!(d.vpa, None);
        assert!(!d.is_empty());
    }

    #[test]
    fn a_malformed_ifsc_is_refused_and_named() {
        let message = refused(Destination::parse(
            Some("HDFC1234"),
            Some("XXXXXX1234"),
            None,
        ));
        assert!(message.contains("destination_ifsc"), "{message}");
    }

    #[test]
    fn an_ifsc_and_a_masked_account_number_go_together() {
        for (ifsc, account) in [(Some("HDFC0001234"), None), (None, Some("XXXXXX1234"))] {
            let message = refused(Destination::parse(ifsc, account, None));
            assert!(
                message.contains("destination_ifsc")
                    && message.contains("destination_account_masked"),
                "{message}"
            );
        }
    }

    #[test]
    fn a_masked_account_number_is_at_most_20_characters() {
        let twenty = "X".repeat(20);
        let twenty_one = "X".repeat(21);
        assert!(Destination::parse(Some("HDFC0001234"), Some(twenty.as_str()), None).is_ok());
        let message = refused(Destination::parse(
            Some("HDFC0001234"),
            Some(twenty_one.as_str()),
            None,
        ));
        assert!(
            message.contains("destination_account_masked") && message.contains("20"),
            "{message}"
        );
    }

    #[test]
    fn a_vpa_is_a_name_and_a_handle() {
        let d = Destination::parse(None, None, Some("holder@okbank")).unwrap();
        assert_eq!(d.vpa.as_deref(), Some("holder@okbank"));
        for bad in ["holder", "@okbank", "holder@", "a@b@c"] {
            let message = refused(Destination::parse(None, None, Some(bad)));
            assert!(message.contains("destination_vpa"), "{bad}: {message}");
        }
    }

    #[test]
    fn a_vpa_is_at_most_255_characters() {
        // "@okbank" is 7 characters.
        let long = format!("{}@okbank", "a".repeat(248));
        let too_long = format!("{}@okbank", "a".repeat(249));
        assert!(Destination::parse(None, None, Some(long.as_str())).is_ok());
        let message = refused(Destination::parse(None, None, Some(too_long.as_str())));
        assert!(message.contains("255"), "{message}");
    }

    #[test]
    fn a_destination_shows_the_parts_it_has() {
        let bank = Destination::parse(Some("HDFC0001234"), Some("XXXXXX1234"), None).unwrap();
        assert_eq!(bank.to_string(), "HDFC0001234 · XXXXXX1234");
        let vpa = Destination::parse(None, None, Some("holder@okbank")).unwrap();
        assert_eq!(vpa.to_string(), "holder@okbank");
        assert_eq!(Destination::default().to_string(), "");
    }

    #[test]
    fn a_vpa_may_come_with_a_bank_account() {
        let d = Destination::parse(
            Some("HDFC0001234"),
            Some("XXXXXX1234"),
            Some("holder@okbank"),
        )
        .unwrap();
        assert!(d.ifsc.is_some() && d.vpa.is_some());
    }
}
