//! Strongly typed identifiers.
//!
//! Database row identifiers are wrapped in distinct types so that an entity id
//! can never be passed where a version id is expected. File paths and line
//! numbers are deliberately *not* identities; see `docs/data-model.md`.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

macro_rules! row_id {
    ($(#[$meta:meta])* $name:ident, $prefix:literal) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(i64);

        impl $name {
            /// Wraps a raw row identifier.
            pub const fn new(raw: i64) -> Self {
                Self(raw)
            }

            /// Returns the raw row identifier.
            pub const fn get(self) -> i64 {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, concat!($prefix, ":{}"), self.0)
            }
        }
    };
}

row_id!(
    /// Identifies an immutable analysis snapshot.
    SnapshotId,
    "snap"
);
row_id!(
    /// Identifies a logical entity (file, module, package, or symbol) across snapshots.
    EntityId,
    "id"
);
row_id!(
    /// Identifies the state of an entity in one or more snapshots.
    VersionId,
    "ver"
);
row_id!(
    /// Identifies a logical relationship between entities across snapshots.
    EdgeId,
    "edge"
);

/// Identifies a project independently of where its root directory lives.
///
/// A project id is 128 random bits created when a project is first indexed.
/// It is rendered as 32 lowercase hexadecimal characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProjectId([u8; 16]);

impl ProjectId {
    /// Creates a project id from raw bytes.
    pub const fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    /// Returns the raw bytes of this id.
    pub const fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }
}

impl fmt::Display for ProjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.0 {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

/// Error returned when parsing a [`ProjectId`] from text fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseProjectIdError;

impl fmt::Display for ParseProjectIdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("project id must be 32 hexadecimal characters")
    }
}

impl std::error::Error for ParseProjectIdError {}

impl FromStr for ProjectId {
    type Err = ParseProjectIdError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.as_bytes();
        if s.len() != 32 {
            return Err(ParseProjectIdError);
        }
        let mut bytes = [0u8; 16];
        for (i, pair) in s.chunks_exact(2).enumerate() {
            let hi = hex_value(pair[0]).ok_or(ParseProjectIdError)?;
            let lo = hex_value(pair[1]).ok_or(ParseProjectIdError)?;
            bytes[i] = (hi << 4) | lo;
        }
        Ok(Self(bytes))
    }
}

const fn hex_value(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_ids_display_with_prefix() {
        assert_eq!(SnapshotId::new(42).to_string(), "snap:42");
        assert_eq!(EntityId::new(7).to_string(), "id:7");
        assert_eq!(VersionId::new(1).to_string(), "ver:1");
        assert_eq!(EdgeId::new(3).to_string(), "edge:3");
    }

    #[test]
    fn project_id_round_trips_through_text() {
        let id = ProjectId::from_bytes([
            0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd,
            0xee, 0xff,
        ]);
        let text = id.to_string();
        assert_eq!(text, "00112233445566778899aabbccddeeff");
        assert_eq!(text.parse::<ProjectId>(), Ok(id));
        assert_eq!(text.to_uppercase().parse::<ProjectId>(), Ok(id));
    }

    #[test]
    fn project_id_rejects_malformed_text() {
        assert!("".parse::<ProjectId>().is_err());
        assert!("0011".parse::<ProjectId>().is_err());
        assert!(
            "zz112233445566778899aabbccddeeff"
                .parse::<ProjectId>()
                .is_err()
        );
        assert!(
            "00112233445566778899aabbccddeeff00"
                .parse::<ProjectId>()
                .is_err()
        );
    }
}
