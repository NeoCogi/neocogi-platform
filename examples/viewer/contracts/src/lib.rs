//! Native viewer service contract shared by the host and its presentation plugin.
#![deny(missing_docs)]
extern crate self as neocogi_viewer_contracts;

/// Generated using canonical Platform and scene definitions from their owners.
pub mod abi {
    include!(env!("VIEWER_BINDINGS"));
}
