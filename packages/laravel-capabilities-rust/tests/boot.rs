//! RS-005: boot fails on a duplicate, malformed or reserved name and on an unknown surface.
//! Also the registration surface: `Surfaces`, `Caller`, effective surfaces and the provider.

mod common;

use std::sync::Arc;

use common::{
    CountOutput, MessageInput, Probe, RefEcho, User, reference_builder, reference_config,
};
use laravel_capabilities::prelude::*;
use laravel_capabilities::{
    BootError, CapabilitiesServiceProvider, RegistryBuilder, RegistryConfig,
};

macro_rules! named {
    ($ty:ident, $name:expr) => {
        struct $ty;

        impl Capability<User> for $ty {
            const NAME: &'static str = $name;
            const DESCRIPTION: &'static str = "A capability for boot tests.";
            type Input = MessageInput;
            type Output = CountOutput;

            async fn authorize(&self, _: &Invocation<User>, _: &MessageInput) -> Decision {
                Decision::Allow
            }

            async fn run(
                &self,
                _: &Invocation<User>,
                _: MessageInput,
            ) -> Result<CountOutput, DomainError> {
                Ok(CountOutput { count: 1 })
            }
        }
    };
}

named!(Dup, "ref-echo");
named!(Upper, "Create-Invoice");
named!(LeadingDash, "-create");
named!(Underscore, "create_invoice");
named!(Empty, "");
named!(Spaced, "create invoice");
named!(Health, "health");
named!(Auth, "auth");
named!(Approvals, "approvals");
named!(McpRoute, "mcp");
named!(Digits, "9-lives");
named!(Everywhere, "everywhere");

fn probe() -> Arc<Probe> {
    Arc::new(Probe::default())
}

#[test]
fn the_reference_catalog_boots_in_registration_order() {
    let registry = reference_builder(&probe())
        .build(&reference_config())
        .unwrap();
    assert_eq!(
        registry.names(),
        [
            "ref-echo",
            "ref-create",
            "ref-http-only",
            "ref-forbidden",
            "ref-domain-error",
            "ref-bad-output"
        ]
    );
    assert_eq!(registry.len(), 6);
    assert!(!registry.is_empty());
    let echo = registry.get("ref-echo").expect("ref-echo is registered");
    assert_eq!(echo.name(), "ref-echo");
    assert_eq!(echo.description(), "Read-only. Returns its input.");
    assert!(!echo.mutates());
    assert!(registry.get("ref-create").unwrap().mutates());
    assert!(registry.get("nope").is_none());
}

#[test]
fn a_duplicate_name_fails_boot() {
    let error = RegistryBuilder::<User>::new()
        .add(RefEcho(probe()))
        .add(Dup)
        .build(&RegistryConfig::default())
        .err()
        .unwrap();
    assert_eq!(error, BootError::DuplicateName("ref-echo".to_string()));
    assert_eq!(
        error.to_string(),
        "capability \"ref-echo\" is registered twice"
    );
}

#[test]
fn a_malformed_name_fails_boot() {
    let builders: Vec<(&str, RegistryBuilder<User>)> = vec![
        ("Create-Invoice", RegistryBuilder::new().add(Upper)),
        ("-create", RegistryBuilder::new().add(LeadingDash)),
        ("create_invoice", RegistryBuilder::new().add(Underscore)),
        ("", RegistryBuilder::new().add(Empty)),
        ("create invoice", RegistryBuilder::new().add(Spaced)),
    ];
    for (name, builder) in builders {
        let error = builder.build(&RegistryConfig::default()).err().unwrap();
        assert_eq!(error, BootError::InvalidName(name.to_string()));
        assert!(error.to_string().contains("[a-z0-9][a-z0-9-]*"), "{error}");
    }
}

#[test]
fn a_name_may_start_with_a_digit() {
    let registry = RegistryBuilder::<User>::new()
        .add(Digits)
        .build(&RegistryConfig::default())
        .unwrap();
    assert_eq!(registry.names(), ["9-lives"]);
}

#[test]
fn a_reserved_name_fails_boot() {
    let builders: Vec<(&str, RegistryBuilder<User>)> = vec![
        ("health", RegistryBuilder::new().add(Health)),
        ("auth", RegistryBuilder::new().add(Auth)),
        ("approvals", RegistryBuilder::new().add(Approvals)),
        // Reserved whether or not the `mcp` feature is on, so turning it on never breaks boot.
        ("mcp", RegistryBuilder::new().add(McpRoute)),
    ];
    for (name, builder) in builders {
        let error = builder.build(&RegistryConfig::default()).err().unwrap();
        assert_eq!(error, BootError::ReservedName(name.to_string()));
        assert!(error.to_string().contains("reserved"), "{error}");
    }
}

#[cfg(not(any(feature = "mcp", feature = "agent")))]
#[test]
fn an_unknown_surface_in_config_fails_boot() {
    let config = RegistryConfig {
        surfaces: vec!["http".to_string(), "ftp".to_string()],
        ..RegistryConfig::default()
    };
    let error = reference_builder(&probe()).build(&config).err().unwrap();
    assert_eq!(error, BootError::UnknownSurface("ftp".to_string()));
    assert_eq!(
        error.to_string(),
        "unknown surface \"ftp\" in config; known surfaces are web, http, cli, artisan and job"
    );
}

#[test]
fn config_defaults_to_every_surface_and_output_validation() {
    let config = RegistryConfig::default();
    if !cfg!(any(feature = "mcp", feature = "agent")) {
        assert_eq!(config.surfaces, ["web", "http", "cli", "artisan", "job"]);
    }
    assert_eq!(config.surfaces, Surfaces::all().names());
    assert!(config.validate_output);
    assert_eq!(config.idempotency_ttl_hours, 24);
}

#[test]
fn effective_surfaces_are_the_capability_surfaces_within_the_global_set() {
    let registry = RegistryBuilder::<User>::new()
        .add(Everywhere)
        .add(common::RefHttpOnly(probe()))
        .build(&RegistryConfig {
            surfaces: vec![" cli ".to_string(), String::new(), "artisan".to_string()],
            ..RegistryConfig::default()
        })
        .unwrap();
    assert_eq!(
        registry.global_surfaces(),
        Surfaces::CLI | Surfaces::ARTISAN
    );
    assert_eq!(
        registry.effective_surfaces("everywhere"),
        Some(Surfaces::CLI | Surfaces::ARTISAN)
    );
    assert_eq!(
        registry.effective_surfaces("ref-http-only"),
        Some(Surfaces::empty())
    );
    assert_eq!(registry.effective_surfaces("nope"), None);
}

#[test]
fn surfaces_combine_and_name_themselves() {
    let all = Surfaces::all();
    if !cfg!(any(feature = "mcp", feature = "agent")) {
        assert_eq!(
            all,
            Surfaces::WEB | Surfaces::HTTP | Surfaces::CLI | Surfaces::ARTISAN | Surfaces::JOB
        );
        assert_eq!(all.names(), ["web", "http", "cli", "artisan", "job"]);
    }
    assert_eq!(
        (Surfaces::JOB | Surfaces::ARTISAN | Surfaces::WEB | Surfaces::CLI).names(),
        ["web", "cli", "artisan", "job"],
        "names come in wire order, whatever order the set was built in"
    );
    assert!(Surfaces::WEB.allows(Caller::Web));
    assert!(!Surfaces::WEB.allows(Caller::Http));
    assert!(!(Surfaces::HTTP | Surfaces::CLI).allows(Caller::Web));
    assert_eq!(Surfaces::from_names(["web"]).unwrap(), Surfaces::WEB);
    if !cfg!(any(feature = "mcp", feature = "agent")) {
        assert_eq!(
            Surfaces::from_names(["job", "artisan", "cli", "http", "web"]).unwrap(),
            Surfaces::all()
        );
    }
    assert_eq!(
        Surfaces::from_names(["WEB"]).unwrap_err(),
        BootError::UnknownSurface("WEB".to_string())
    );
    assert_eq!(Surfaces::empty().names(), Vec::<&str>::new());
    assert!(Surfaces::empty().is_empty());
    assert!(!all.is_empty());
    assert_eq!(all & Surfaces::CLI, Surfaces::CLI);
    assert_eq!(all.intersection(Surfaces::HTTP), Surfaces::HTTP);
    assert!(all.contains(Surfaces::HTTP | Surfaces::CLI));
    assert!(!Surfaces::HTTP.contains(Surfaces::CLI));
    assert!(Surfaces::CLI.allows(Caller::Cli));
    assert!(!Surfaces::CLI.allows(Caller::Http));
    assert!(Surfaces::ARTISAN.allows(Caller::Artisan));
    assert!(Surfaces::JOB.allows(Caller::Job));
    assert!(!Surfaces::JOB.allows(Caller::Artisan));
    assert!(!(Surfaces::HTTP | Surfaces::CLI).allows(Caller::Job));
    assert_eq!(Surfaces::default(), Surfaces::all());
    assert_eq!(
        format!("{:?}", Surfaces::HTTP | Surfaces::ARTISAN),
        "Surfaces([\"http\", \"artisan\"])"
    );
    assert_eq!(
        Surfaces::from_names(["http", " artisan", ""]).unwrap(),
        Surfaces::HTTP | Surfaces::ARTISAN
    );
    if !cfg!(feature = "mcp") {
        assert_eq!(
            Surfaces::from_names(["mcp"]).unwrap_err(),
            BootError::UnknownSurface("mcp".to_string()),
            "mcp is a surface only with the feature"
        );
    }
    if !cfg!(feature = "agent") {
        assert_eq!(
            Surfaces::from_names(["agent"]).unwrap_err(),
            BootError::UnknownSurface("agent".to_string()),
            "agent is a surface only with the feature"
        );
    }
}

#[test]
fn callers_name_their_surface() {
    for (caller, name, surface) in [
        (Caller::Web, "web", Surfaces::WEB),
        (Caller::Http, "http", Surfaces::HTTP),
        (Caller::Cli, "cli", Surfaces::CLI),
        (Caller::Artisan, "artisan", Surfaces::ARTISAN),
        (Caller::Job, "job", Surfaces::JOB),
    ] {
        assert_eq!(caller.as_str(), name);
        assert_eq!(caller.to_string(), name);
        assert_eq!(caller.surface(), surface);
        assert_eq!(serde_json::to_value(caller).unwrap(), name);
    }
}

#[test]
fn only_cli_and_http_come_from_a_token_row() {
    assert_eq!(Caller::from_token_value("cli"), Some(Caller::Cli));
    assert_eq!(Caller::from_token_value("http"), Some(Caller::Http));
    assert_eq!(Caller::from_token_value("artisan"), None);
    assert_eq!(
        Caller::from_token_value("job"),
        None,
        "only the bus's queued job is a job caller"
    );
    assert_eq!(
        Caller::from_token_value("web"),
        None,
        "a browser session is never a token"
    );
    assert_eq!(Caller::from_token_value("WEB"), None);
    assert_eq!(Caller::from_token_value("CLI"), None);
    assert_eq!(Caller::from_token_value("admin"), None);
    assert_eq!(Caller::from_token_value(""), None);
}

#[test]
fn decisions_come_from_booleans() {
    assert_eq!(Decision::from(true), Decision::Allow);
    assert_eq!(Decision::from(false), Decision::Deny);
    assert!(Decision::Allow.is_allowed());
    assert!(!Decision::Deny.is_allowed());
}

#[test]
fn an_actor_is_a_user_by_default() {
    assert_eq!(User { id: 7 }.actor_type(), "user");
    assert_eq!(User { id: 7 }.actor_id(), "7");
}

#[test]
fn the_provider_holds_the_one_registration_path() {
    fn is_service_provider<P: laravel::foundation::ServiceProvider>(_: &P) {}

    let provider = CapabilitiesServiceProvider::<User>::new()
        .add(RefEcho(probe()))
        .add(Everywhere);
    is_service_provider(&provider);
    let registry = provider.build(&RegistryConfig::default()).unwrap();
    assert_eq!(registry.names(), ["ref-echo", "everywhere"]);

    let failing = CapabilitiesServiceProvider::<User>::default().add(Health);
    assert_eq!(
        failing.build(&RegistryConfig::default()).err().unwrap(),
        BootError::ReservedName("health".to_string())
    );
    assert!(
        RegistryBuilder::<User>::default()
            .build(&RegistryConfig::default())
            .unwrap()
            .is_empty()
    );
}
