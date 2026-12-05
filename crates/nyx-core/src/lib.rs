//! Nyx core: the data model, a timestamped history store and the sampler that fills it.
//! The UI reads [`State`] through [`Sampler::state`] and never talks to the OS directly.

pub mod appinfo;
pub mod clean;
pub mod disk;
pub mod gpu;
pub mod hwinfo;
pub mod netinfo;
pub mod scan;
pub mod speedtest;
pub mod update;
pub mod power;
pub mod problems;
pub mod lockers;
pub mod netprocs;
pub mod admin;
pub mod ups;
pub mod sensors;
pub mod net;
pub mod system;
mod history;
mod platform;
mod sampler;
mod source;

pub use history::{Series, clock};
pub use platform::{OsExtra, ProcAction, open_location, proc_action, restart, restartable};
pub use sampler::{CpuStatic, ProcHist, DiskState, GpuState, MemDetails, NetState, ProcInfo, ProcStatus, Sampler, State, View, FAST_HZ, SLOW_HZ};
