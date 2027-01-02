pub(crate) mod entry;
mod error;
pub(crate) mod handle;
pub(crate) mod scan;
pub(crate) mod stat;
pub(crate) mod types;
pub use types::FileTypeExt;

pub(crate) fn join_u32(high: u32, low: u32) -> u64 {
    ((high as u64) << 32) | (low as u64)
}
