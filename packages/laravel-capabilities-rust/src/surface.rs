//! Surfaces a capability may be invoked on, and the caller an invocation came from.

use std::fmt;
use std::ops::{BitAnd, BitOr};

use serde::Serialize;

use crate::error::BootError;

/// A set of surfaces: `web`, `http`, `cli`, `artisan` and `job`, `mcp` with the `mcp` feature
/// and `agent` with the `agent` feature.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Surfaces(u8);

impl Surfaces {
    /// The `web` surface: a session-authenticated handler in the app's own web routes. Only
    /// server code passes [`Caller::Web`]; no token resolves to it.
    pub const WEB: Surfaces = Surfaces(8);
    /// The `http` surface: a token whose row says `http`.
    pub const HTTP: Surfaces = Surfaces(1);
    /// The `cli` surface: a token whose row says `cli`.
    pub const CLI: Surfaces = Surfaces(2);
    /// The `artisan` surface: the in-server console command.
    pub const ARTISAN: Surfaces = Surfaces(4);
    /// The `job` surface: a [`CapabilityJob`](crate::CapabilityJob) queued with
    /// [`CapabilityBus::dispatch`](crate::CapabilityBus::dispatch). No token resolves to it.
    pub const JOB: Surfaces = Surfaces(32);
    /// The `mcp` surface: the MCP server at `POST {prefix}/mcp`, with a token whose row says
    /// `mcp`.
    #[cfg(feature = "mcp")]
    pub const MCP: Surfaces = Surfaces(16);
    /// The `agent` surface: an app's own assistant, through
    /// [`CapabilityBus::call_tool`](crate::CapabilityBus::call_tool). No token resolves to it.
    #[cfg(feature = "agent")]
    pub const AGENT: Surfaces = Surfaces(64);

    const NAMED: &'static [(Surfaces, &'static str)] = &[
        (Surfaces::WEB, "web"),
        (Surfaces::HTTP, "http"),
        (Surfaces::CLI, "cli"),
        (Surfaces::ARTISAN, "artisan"),
        (Surfaces::JOB, "job"),
        #[cfg(feature = "mcp")]
        (Surfaces::MCP, "mcp"),
        #[cfg(feature = "agent")]
        (Surfaces::AGENT, "agent"),
    ];

    /// Every surface this crate compiles.
    pub const fn all() -> Self {
        let mut bits = 0;
        let mut i = 0;
        while i < Self::NAMED.len() {
            bits |= Self::NAMED[i].0.0;
            i += 1;
        }
        Surfaces(bits)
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

    /// The surface names in wire order: `web`, `http`, `cli`, `artisan`, `job`, then `mcp` and
    /// `agent`.
    pub fn names(self) -> Vec<&'static str> {
        Self::NAMED
            .iter()
            .filter(|(surface, _)| self.contains(*surface))
            .map(|(_, name)| *name)
            .collect()
    }

    /// The config names of every surface this crate compiles: the default global set.
    pub(crate) fn all_names() -> Vec<String> {
        Self::all().names().into_iter().map(str::to_owned).collect()
    }

    /// Parse config names. Names are trimmed and empty names skipped; anything else that is not
    /// a known surface fails boot.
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

/// Every surface name in wire order, as prose: `web, http, cli, artisan and job`, followed by
/// `mcp` and `agent` when their features are on, such as `web, http, cli, artisan, job and mcp`.
pub(crate) fn known_surfaces() -> String {
    let mut names = Surfaces::all().names();
    let last = names.pop().unwrap_or_default();
    format!("{} and {last}", names.join(", "))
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
/// that calls the bus — and never from the request. New callers may be added, so a match outside
/// the crate needs a wildcard arm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum Caller {
    /// A session-authenticated web handler. Server code passes it; no token resolves to it.
    Web,
    /// A token whose row says `http`.
    Http,
    /// A token whose row says `cli`.
    Cli,
    /// The in-server console command.
    Artisan,
    /// A queued [`CapabilityJob`](crate::CapabilityJob). No token resolves to it.
    Job,
    /// The MCP server: a token whose row says `mcp`.
    #[cfg(feature = "mcp")]
    Mcp,
    /// An app's own assistant, through
    /// [`CapabilityBus::call_tool`](crate::CapabilityBus::call_tool). No token resolves to it.
    #[cfg(feature = "agent")]
    Agent,
}

impl Caller {
    pub const fn as_str(self) -> &'static str {
        match self {
            Caller::Web => "web",
            Caller::Http => "http",
            Caller::Cli => "cli",
            Caller::Artisan => "artisan",
            Caller::Job => "job",
            #[cfg(feature = "mcp")]
            Caller::Mcp => "mcp",
            #[cfg(feature = "agent")]
            Caller::Agent => "agent",
        }
    }

    /// The surface a call from this caller needs.
    pub const fn surface(self) -> Surfaces {
        match self {
            Caller::Web => Surfaces::WEB,
            Caller::Http => Surfaces::HTTP,
            Caller::Cli => Surfaces::CLI,
            Caller::Artisan => Surfaces::ARTISAN,
            Caller::Job => Surfaces::JOB,
            #[cfg(feature = "mcp")]
            Caller::Mcp => Surfaces::MCP,
            #[cfg(feature = "agent")]
            Caller::Agent => Surfaces::AGENT,
        }
    }

    /// The token callers this build accepts, as prose: `cli or http`, or `cli, http or mcp` with
    /// the `mcp` feature.
    pub(crate) const TOKEN_CALLERS: &'static str = if cfg!(feature = "mcp") {
        "cli, http or mcp"
    } else {
        "cli or http"
    };

    /// The caller a token row names. Only `cli` and `http` come from a token, and `mcp` with the
    /// `mcp` feature; any other value, `web`, `job` and `agent` included, fails closed.
    pub fn from_token_value(value: &str) -> Option<Caller> {
        match value {
            "cli" => Some(Caller::Cli),
            "http" => Some(Caller::Http),
            #[cfg(feature = "mcp")]
            "mcp" => Some(Caller::Mcp),
            _ => None,
        }
    }
}

impl fmt::Display for Caller {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
