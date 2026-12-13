//! The service provider: config, boot errors, and the routes it registers in the `api` group.

mod common;

use std::sync::Arc;

use laravel::config::{Config, Env};
use laravel::foundation::ServiceProvider;
use laravel_capabilities::{
    BootError, CapabilitiesConfig, CapabilitiesServiceProvider, InMemoryIdempotencyStore,
    RegistryConfig,
};

use common::{Probe, RefEcho, User};

fn env(pairs: &[(&str, &str)]) -> Env {
    pairs.iter().copied().collect()
}

fn provider() -> CapabilitiesServiceProvider<User> {
    CapabilitiesServiceProvider::<User>::new().add(RefEcho(Arc::new(Probe::default())))
}

fn config(surfaces: &[&str]) -> CapabilitiesConfig {
    CapabilitiesConfig {
        surfaces: surfaces.iter().map(|name| name.to_string()).collect(),
        ..CapabilitiesConfig::default()
    }
}

#[test]
fn the_config_defaults_match_the_spec() {
    let config = CapabilitiesConfig::from_env(&env(&[]));
    assert_eq!(config.prefix, "capabilities");
    if !cfg!(any(feature = "mcp", feature = "agent")) {
        assert_eq!(config.surfaces, ["web", "http", "cli", "artisan", "job"]);
    }
    assert_eq!(
        config.surfaces,
        laravel_capabilities::Surfaces::all().names(),
        "unset means every compiled surface"
    );
    assert!(config.validate_output);
    assert_eq!(config.idempotency_ttl_hours, 24);

    let default = CapabilitiesConfig::default();
    assert_eq!(default.prefix, config.prefix);
    assert_eq!(default.surfaces, config.surfaces);
    assert_eq!(default.validate_output, config.validate_output);
    assert_eq!(default.idempotency_ttl_hours, config.idempotency_ttl_hours);
}

#[test]
fn a_blank_surfaces_env_is_the_default_and_artisan_alone_serves_no_routes() {
    // The env treats a blank value as unset, so an app that wants no routes names only surfaces
    // that serve none.
    for blank in ["", "null", "(empty)"] {
        let config = CapabilitiesConfig::from_env(&env(&[("CAPABILITIES_SURFACES", blank)]));
        assert_eq!(
            config.surfaces,
            laravel_capabilities::Surfaces::all().names(),
            "{blank:?}"
        );
    }
    let config = CapabilitiesConfig::from_env(&env(&[("CAPABILITIES_SURFACES", "artisan")]));
    let mount = provider().mount(&config).expect("mounts");
    assert!(mount.routes().is_empty());
}

#[test]
fn the_config_reads_its_four_env_keys() {
    let config = CapabilitiesConfig::from_env(&env(&[
        ("CAPABILITIES_PREFIX", "caps"),
        ("CAPABILITIES_SURFACES", "http,cli"),
        ("CAPABILITIES_VALIDATE_OUTPUT", "false"),
        ("CAPABILITIES_IDEMPOTENCY_TTL_HOURS", "6"),
    ]));
    assert_eq!(config.prefix, "caps");
    assert_eq!(config.surfaces, ["http", "cli"]);
    assert!(!config.validate_output);
    assert_eq!(config.idempotency_ttl_hours, 6);
    assert_eq!(
        config.registry_config(),
        RegistryConfig {
            surfaces: vec!["http".to_string(), "cli".to_string()],
            validate_output: false,
            idempotency_ttl_hours: 6,
        }
    );
}

#[test]
fn the_provider_config_hook_loads_the_section_from_the_env() {
    let mut config = Config::default();
    provider().config(&mut config, &env(&[("CAPABILITIES_PREFIX", "ops/caps")]));
    let section = config
        .get::<CapabilitiesConfig>()
        .expect("the section is set");
    assert_eq!(section.prefix, "ops/caps");
}

#[test]
fn an_unknown_surface_fails_mount() {
    let error = provider()
        .mount(&config(&["http", "sms"]))
        .err()
        .expect("mount fails");
    assert_eq!(error, BootError::UnknownSurface("sms".to_string()));
}

#[test]
fn a_bad_capability_fails_mount() {
    let provider = provider().add(RefEcho(Arc::new(Probe::default())));
    let error = provider
        .mount(&CapabilitiesConfig::default())
        .err()
        .expect("mount fails");
    assert_eq!(error, BootError::DuplicateName("ref-echo".to_string()));
}

#[test]
fn the_mount_routes_follow_the_configured_prefix() {
    let mount = provider()
        .idempotency(Arc::new(InMemoryIdempotencyStore::new()))
        .mount(&CapabilitiesConfig {
            prefix: "/ops/caps/".to_string(),
            ..CapabilitiesConfig::default()
        })
        .expect("mounts");
    let paths: Vec<&str> = mount
        .routes()
        .iter()
        .map(|route| route.path.as_str())
        .collect();
    assert_eq!(paths[0], "/ops/caps");
    assert_eq!(paths[8], "/ops/caps/{name}");
    assert_eq!(mount.bus().registry().len(), 1);
}

#[test]
fn without_http_or_cli_the_mount_has_no_routes() {
    let mount = provider().mount(&config(&["artisan"])).expect("mounts");
    assert!(mount.routes().is_empty());
}

#[test]
fn web_alone_serves_no_capability_routes_and_narrows_the_global_set() {
    // The capability API is token-only; a browser reaches the bus through the app's own web
    // routes, so a web-only config mounts nothing here.
    let config = CapabilitiesConfig::from_env(&env(&[("CAPABILITIES_SURFACES", "web")]));
    let mount = provider().mount(&config).expect("mounts");
    assert!(mount.routes().is_empty());
    assert_eq!(
        mount.bus().registry().global_surfaces(),
        laravel_capabilities::Surfaces::WEB
    );
}

#[test]
fn a_set_surfaces_env_narrows_web_out() {
    let config = CapabilitiesConfig::from_env(&env(&[("CAPABILITIES_SURFACES", "http,cli")]));
    let mount = provider().mount(&config).expect("mounts");
    let global = mount.bus().registry().global_surfaces();
    assert!(!global.allows(laravel_capabilities::Caller::Web));
    assert_eq!(global.names(), ["http", "cli"]);
}

#[test]
fn the_default_config_mounts_web_in_the_global_set() {
    let mount = provider()
        .mount(&CapabilitiesConfig::default())
        .expect("mounts");
    assert_eq!(
        mount.bus().registry().global_surfaces(),
        laravel_capabilities::Surfaces::all()
    );
    assert!(!mount.routes().is_empty());
}

#[test]
fn the_registry_still_builds_with_the_one_registration_path() {
    let registry = provider()
        .build(&CapabilitiesConfig::default().registry_config())
        .expect("builds");
    assert!(registry.get("ref-echo").is_some());
}

#[test]
fn none_is_an_unknown_surface_like_any_other_name() {
    for surfaces in ["none", "none,http"] {
        let config = CapabilitiesConfig::from_env(&env(&[("CAPABILITIES_SURFACES", surfaces)]));
        let error = provider().mount(&config).err().expect("mount fails");
        assert_eq!(
            error,
            BootError::UnknownSurface("none".to_string()),
            "{surfaces}"
        );
    }
}
