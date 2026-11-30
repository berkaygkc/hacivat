//! The driver layer (HV-DRV-01 to -05, HV-CONN-03): the driver and raw-connection traits, the
//! engine catalog and registry, server detection, option sanitizing, error classification, URL
//! templates and parsing, and (feature `fake`) a scripted test driver. Traits and types are
//! complete since Task 1; bodies arrive in Tasks 2, 3, 7 and 10.

// `RawError` carries the server's message by value (HV-CONN-03, I18N-14), so its size is by
// design; it travels once per failed call.
#![allow(
    clippy::result_large_err,
    reason = "RawError is a fixed interface; one per failed call"
)]

pub mod catalog;
pub mod driver;
pub mod errors;
#[cfg(feature = "fake")]
pub mod fake;
// ## m4b-demofix-10 fix round 2 (R2)
pub mod keywords;
pub mod registry;
pub mod sanitize;
pub mod server;
// ## m3a-t01b-seams: typed streaming (HV-RES-04).
pub mod typed;
pub mod url;

pub use catalog::{CatalogError, ConnTypeSpec, DefaultOption, EngineCatalog, EngineSpec};
pub use driver::{
    CancelHandle, CancelMechanism, Driver, DriverCaps, DriverConnect, DriverDescriptor,
    DriverEvent, DriverEvents, Endpoint, ExecOpts, ExecSummary, InsecureAuth, ProbeWarning,
    Protocol, RawConn, TxStatus,
};
pub use errors::{
    Classified, Phase, RawError, RawErrorKind, ServerMessage, classify, classify_ssh, fixes_for,
    reachable_classes,
};
pub use registry::DriverRegistry;
pub use sanitize::{SanitizeInput, Violation, ViolationReason, sanitize};
pub use server::{SemVerLoose, ServerInfo, Support, detect_mysql_family, support_status};
pub use url::carries_secret; // ## m2b-t01-interfaces: the secret-scan invariant (M2a T7)
// ## m3a-t01b-seams
pub use typed::{
    CloseHow, Closed, NoticeSeverity, QueryDone, QueryEvent, QuerySpec, ResultEnd, TypedCaps,
};
// ## m3b-t01c-core-seams
pub use typed::Notice;
// ## m3b-t13-drivers
pub use typed::CloseReport;
// ## m3b-t18-safe06 (named exception)
pub use driver::SessionSettings;
