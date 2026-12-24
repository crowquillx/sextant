//! What Sextant and its Path of Building worker say to each other: one JSON object per line,
//! requests on the worker's standard input, replies on its standard output.
//!
//! The worker first replies [`Reply::Ready`] (or [`Reply::Error`] when PoB can't start), then
//! answers each request with one reply, in order.

use serde::{Deserialize, Serialize};

use crate::stats::{Baseline, Comparison};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    /// Load a build from its PoB XML. Replaces the build loaded before.
    Load { xml: String },
    /// Load a character of the official site through PoB's own importer. Replaces the build loaded
    /// before. `character` is what [`sextant_core::build::BuildExtras::site`] holds.
    Import { character: String },
    /// Compare an item, as copied from the game, with what the build wears. `slot` limits the
    /// comparison to one of PoB's slots, such as `Ring 1`.
    Compare { item: String, slot: Option<String> },
    /// Exit.
    Quit,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "reply", rename_all = "snake_case")]
pub enum Reply {
    Ready { version: String },
    Loaded { baseline: Baseline },
    /// `xml` is the imported character as a PoB document, to load it again.
    Imported { baseline: Baseline, xml: String },
    Compared { comparison: Comparison },
    Error { message: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_line_each() {
        let r = Request::Compare { item: "Rarity: Rare\nFoo\nRuby Ring".into(), slot: Some("Ring 1".into()) };
        let line = serde_json::to_string(&r).unwrap();
        assert!(!line.contains('\n'));
        assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), r);
        let ready: Reply = serde_json::from_str(r#"{"reply":"ready","version":"2.69.1"}"#).unwrap();
        assert_eq!(ready, Reply::Ready { version: "2.69.1".into() });
    }
}
