//! Drive model and health engines. `no_std + alloc` so the same code runs in the daemon, the CLI and the pre-OS
//! (UEFI) edition.
//!
//! * [`model`]: [`Drive`], [`Identity`], [`SmartSource`] and the stable [`device_id`].
//! * [`attr`]: generic ATA attribute names, vendor name overrides and attribute roles.
//! * [`health`]: the explainable default health model ([`health::assess`]).
//! * [`temp`], [`power`]: temperature evaluation and power-on-time normalization.
//! * [`perf`]: the performance indicator; [`life`]: remaining-lifetime estimate with a robust trend fit.
//!
//! Nothing here performs I/O or allocates on a per-poll hot path except the small reason list of a health report.
#![no_std]
extern crate alloc;

pub mod adjust;
pub mod attr;
mod vendor_names;
pub mod health;
pub mod life;
pub mod model;
pub mod perf;
pub mod power;
pub mod rawfmt;
pub mod ssd_db;
pub mod temp;

mod fmath;

pub use adjust::Adjustment;
pub use attr::{Family, NameOverride, attribute_name, attribute_name_for, generic_name, ssd_family};
pub use health::{HealthParams, HealthReport, Indicator, Reason, Status, assess};
pub use life::{LifetimeEstimate, LifetimeInput, LifetimeParams, Sample, ThermalPolicy, estimate as estimate_lifetime};
pub use model::{BusKind, DbInfo, Drive, Identity, MediaKind, NvmeIdentify, ScsiHealth, SmartSource, device_id};
pub use perf::{PerfInputs, PerfReport, performance};
pub use power::{PowerOnOverride, PowerOnUnit};
pub use temp::{TempLimits, TempReport, TempState, evaluate as evaluate_temperature, evaluate_with as evaluate_temperature_with};
pub use dv_safety::DeviceId;
