//! What the rest of the app uses: the current keyboard's layout and what its keys can do.
//!
//! The byte formats live in the family modules (`family::sonix` for the RK61); the layout comes
//! from the current model's layout file (`models`). Only the Sonix family can be written to so
//! far, so its effects, targets and section builders are re-exported here.

pub use crate::family::sonix::*;
pub use crate::models::Key;

/// The keys of the model the app is editing.
pub fn layout() -> &'static [Key] {
    crate::models::current().keys
}

pub fn key_by_id(id: &str) -> Option<&'static Key> {
    crate::models::current().key_by_id(id)
}

pub fn key_by_code(code: u8) -> Option<&'static Key> {
    crate::models::current().key_by_code(code)
}
