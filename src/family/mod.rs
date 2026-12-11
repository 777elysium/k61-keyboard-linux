//! Keyboard families: RK boards built on the same controller chip share one protocol.
//!
//! - **Sonix** (`sonix`): the RK61 hot-swap RGB, USB 0c45:8016. Fully supported.
//! - **Sinowealth** (`sinowealth`): most other RK models, USB vendor 258a. Detected and reported,
//!   not written to yet.
//!
//! A model (layout, LED numbers, USB IDs) is described by a layout file; see `models`.

pub mod sinowealth;
pub mod sonix;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    Sonix,
    Sinowealth,
}

impl Family {
    pub fn id(&self) -> &'static str {
        match self {
            Family::Sonix => "sonix",
            Family::Sinowealth => "sinowealth",
        }
    }

    pub fn from_id(s: &str) -> Option<Family> {
        match s.to_ascii_lowercase().as_str() {
            "sonix" => Some(Family::Sonix),
            "sinowealth" => Some(Family::Sinowealth),
            _ => None,
        }
    }

    pub fn chip(&self) -> &'static str {
        match self {
            Family::Sonix => "Sonix",
            Family::Sinowealth => "Sinowealth",
        }
    }

    /// Whether the app can write lighting and keys to this family yet.
    pub fn can_write(&self) -> bool {
        matches!(self, Family::Sonix)
    }
}

/// Which family a USB ID belongs to, if it's a known RK keyboard.
pub fn classify(vid: u16, pid: u16) -> Option<Family> {
    if vid == sonix::VID && pid == sonix::PID {
        Some(Family::Sonix)
    } else if sinowealth::is_rk(vid, pid) {
        Some(Family::Sinowealth)
    } else {
        None
    }
}

/// Every USB ID the app recognises as an RK keyboard (for the udev rule and the report).
pub fn known_ids() -> Vec<(u16, u16, Family)> {
    let mut v = vec![(sonix::VID, sonix::PID, Family::Sonix)];
    v.extend(sinowealth::RK_PIDS.iter().map(|p| (sinowealth::VID, *p, Family::Sinowealth)));
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_known_rk_ids_only() {
        assert_eq!(classify(0x0C45, 0x8016), Some(Family::Sonix));
        assert_eq!(classify(0x258A, 0x004A), Some(Family::Sinowealth)); // RK61 (Sinowealth)
        assert_eq!(classify(0x258A, 0x0036), None); // a Glorious mouse, same chip maker
        assert_eq!(classify(0x0C45, 0x671E), None); // a Microdia webcam
        assert_eq!(known_ids().len(), 1 + sinowealth::RK_PIDS.len());
    }
}
