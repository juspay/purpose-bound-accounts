//! Code shared by the API and the admin UI end-to-end tests.

use std::fmt;
use std::str::FromStr;

/// Which of a scenario's accounts a step acts on, written `PB` or `normal`
/// in the features.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountKind {
    Pb,
    Normal,
}

impl FromStr for AccountKind {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "PB" => Ok(Self::Pb),
            "normal" => Ok(Self::Normal),
            other => Err(format!("Unknown account kind {other:?}")),
        }
    }
}

impl fmt::Display for AccountKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Pb => "PB",
            Self::Normal => "normal",
        })
    }
}
