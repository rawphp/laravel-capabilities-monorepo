//! Surfaces a capability may be invoked on, and the caller an invocation came from.

use std::fmt;
use std::ops::{BitAnd, BitOr};

use serde::Serialize;

use crate::error::BootError;

/// A set of v1 surfaces: `http`, `cli` and `artisan`.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Surfaces(u8);

impl Surfaces {
    /// The `http` surface: a token whose row says `http`.
    pub const HTTP: Surfaces = Surfaces(1);
    /// The `cli` surface: a token whose row says `cli`.
    pub const CLI: Surfaces = Surfaces(2);
    /// The `artisan` surface: the in-server console command.
    pub const ARTISAN: Surfaces = Surfaces(4);

    const NAMED: [(Surfaces, &'static str); 3] = [
        (Surfaces::HTTP, "http"),
        (Surfaces::CLI, "cli"),
        (Surfaces::ARTISAN, "artisan"),
    ];

    /// Every v1 surface.
    pub const fn all() -> Self {
        Surfaces(1 | 2 | 4)
    }

    /// No surface.
    pub const fn empty() -> Self {
        Surfaces(0)
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// The surfaces in both sets.
    pub const fn intersection(self, other: Surfaces) -> Self {
        Surfaces(self.0 & other.0)
    }

    /// Whether every surface in `other` is in this set.
    pub const fn contains(self, other: Surfaces) -> bool {
        self.0 & other.0 == other.0
    }

    /// Whether a call from `caller` may run on this set.
    pub const fn allows(self, caller: Caller) -> bool {
        self.contains(caller.surface())
    }

    /// The surface names in wire order: `http`, `cli`, `artisan`.
    pub fn names(self) -> Vec<&'static str> {
        Self::NAMED
            .iter()
            .filter(|(surface, _)| self.contains(*surface))
            .map(|(_, name)| *name)
            .collect()
    }

    /// Parse config names. Names are trimmed and empty names skipped; anything else that is not
    /// a v1 surface fails boot.
    pub fn from_names<I, S>(names: I) -> Result<Self, BootError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut set = Surfaces::empty();
        for name in names {
            let name = name.as_ref().trim();
            if name.is_empty() {
                continue;
            }
            match Self::NAMED.iter().find(|(_, known)| *known == name) {
                Some((surface, _)) => set = set | *surface,
                None => return Err(BootError::UnknownSurface(name.to_string())),
            }
        }
        Ok(set)
    }
}

impl Default for Surfaces {
    fn default() -> Self {
        Surfaces::all()
    }
}

impl BitOr for Surfaces {
    type Output = Surfaces;

    fn bitor(self, other: Surfaces) -> Surfaces {
        Surfaces(self.0 | other.0)
    }
}

impl BitAnd for Surfaces {
    type Output = Surfaces;

    fn bitand(self, other: Surfaces) -> Surfaces {
        self.intersection(other)
    }
}

impl fmt::Debug for Surfaces {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Surfaces").field(&self.names()).finish()
    }
}

/// Where an invocation came from. The server derives it — from the token row, or from the code
/// that calls the bus — and never from the request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Caller {
    Http,
    Cli,
    Artisan,
}

impl Caller {
    pub const fn as_str(self) -> &'static str {
        match self {
            Caller::Http => "http",
            Caller::Cli => "cli",
            Caller::Artisan => "artisan",
        }
    }

    /// The surface a call from this caller needs.
    pub const fn surface(self) -> Surfaces {
        match self {
            Caller::Http => Surfaces::HTTP,
            Caller::Cli => Surfaces::CLI,
            Caller::Artisan => Surfaces::ARTISAN,
        }
    }

    /// The caller a token row names. Only `cli` and `http` come from a token; any other value
    /// fails closed.
    pub fn from_token_value(value: &str) -> Option<Caller> {
        match value {
            "cli" => Some(Caller::Cli),
            "http" => Some(Caller::Http),
            _ => None,
        }
    }
}

impl fmt::Display for Caller {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
