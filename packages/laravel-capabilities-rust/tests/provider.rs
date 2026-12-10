//! The service provider: config, boot errors, and the routes it registers in the `api` group.

mod common;

use std::sync::Arc;

use laravel::config::{Config, Env};
use laravel::foundation::ServiceProvider;
use laravel::routing::Routing;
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
    assert_eq!(config.surfaces, ["http", "cli", "artisan"]);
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
    // The env treats a blank value as unset, so an app that wants no routes says `none`, or
    // names only surfaces that serve none.
    for blank in ["", "null", "(empty)"] {
        let config = CapabilitiesConfig::from_env(&env(&[("CAPABILITIES_SURFACES", blank)]));
        assert_eq!(config.surfaces, ["http", "cli", "artisan"], "{blank:?}");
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

fn registered(routing: Routing) -> String {
    format!("{:?}", routing.collect())
}

#[test]
fn install_registers_the_nine_routes_in_the_api_group() {
    let mut routing = Routing::default();
    provider()
        .install(&CapabilitiesConfig::default(), &mut routing)
        .expect("installs");
    assert_eq!(format!("{routing:?}"), "Routing { files: 1, .. }");

    let routes = registered(routing);
    for uri in [
        "\"/api/capabilities\"",
        "\"/api/capabilities/health\"",
        "\"/api/capabilities/auth/token\"",
        "\"/api/capabilities/auth/device\"",
        "\"/api/capabilities/auth/callback\"",
        "\"/api/capabilities/approvals/{id}/accept\"",
        "\"/api/capabilities/approvals/{id}/reject\"",
        "\"/api/capabilities/{name}\"",
    ] {
        assert!(routes.contains(&format!("uri: {uri}")), "{uri} in {routes}");
    }
    assert_eq!(
        routes.matches("group: Some(Api)").count(),
        9 + 1,
        "{routes}"
    );
}

#[test]
fn install_follows_the_apps_api_prefix() {
    let mut routing = Routing::default();
    routing.api_prefix("/v2");
    provider()
        .install(&CapabilitiesConfig::default(), &mut routing)
        .expect("installs");
    let routes = registered(routing);
    assert!(
        routes.contains("uri: \"/v2/capabilities/{name}\""),
        "{routes}"
    );
}

#[test]
fn without_http_or_cli_install_registers_no_route_file() {
    let mut routing = Routing::default();
    provider()
        .install(&config(&["artisan"]), &mut routing)
        .expect("installs");
    assert_eq!(format!("{routing:?}"), "Routing { files: 0, .. }");
    assert!(!registered(routing).contains("uri:"));
}

#[test]
fn an_unknown_surface_fails_install_and_registers_nothing() {
    let mut routing = Routing::default();
    let error = provider()
        .install(&config(&["http", "sms"]), &mut routing)
        .expect_err("install fails");
    assert_eq!(error, BootError::UnknownSurface("sms".to_string()));
    assert_eq!(format!("{routing:?}"), "Routing { files: 0, .. }");
}

#[test]
fn register_reads_the_section_and_boot_reports_its_error() {
    let provider = provider();
    let mut app_config = Config::default();
    app_config.set(config(&["http", "sms"]));
    let mut routing = Routing::default();
    provider.register_routes(&app_config, &mut routing);
    assert_eq!(format!("{routing:?}"), "Routing { files: 0, .. }");
    let error = provider.boot_result().expect_err("boot fails");
    assert!(
        error.to_string().contains("unknown surface \"sms\""),
        "{error}"
    );
}

#[test]
fn register_without_the_section_uses_the_defaults_and_boots() {
    let provider = provider();
    let mut routing = Routing::default();
    provider.register_routes(&Config::default(), &mut routing);
    assert_eq!(format!("{routing:?}"), "Routing { files: 1, .. }");
    assert!(provider.boot_result().is_ok());
}

#[test]
fn the_registry_still_builds_with_the_one_registration_path() {
    let registry = provider()
        .build(&CapabilitiesConfig::default().registry_config())
        .expect("builds");
    assert!(registry.get("ref-echo").is_some());
}

#[test]
fn a_surfaces_env_of_none_enables_no_surface_and_serves_no_routes() {
    for none in ["none", " none "] {
        let config = CapabilitiesConfig::from_env(&env(&[("CAPABILITIES_SURFACES", none)]));
        assert!(config.registry_config().surfaces.is_empty(), "{none:?}");
        let mount = provider().mount(&config).expect("mounts");
        assert!(mount.routes().is_empty());
        assert!(mount.bus().registry().global_surfaces().is_empty());
        let mut routing = Routing::default();
        provider().install(&config, &mut routing).expect("installs");
        assert_eq!(format!("{routing:?}"), "Routing { files: 0, .. }");
    }
}

#[test]
fn none_named_with_another_surface_is_an_unknown_surface() {
    let error = provider()
        .mount(&config(&["none", "http"]))
        .err()
        .expect("mount fails");
    assert_eq!(error, BootError::UnknownSurface("none".to_string()));
}
