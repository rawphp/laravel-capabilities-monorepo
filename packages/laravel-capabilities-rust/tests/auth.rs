//! RS-007: the in-memory token resolver stores only token hashes and derives the caller
//! from the row.

mod common;

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use common::{TestClock, User, user};
use laravel_capabilities::prelude::*;
use laravel_capabilities::{InMemoryTokenResolver, TokenResolver, hash_token};

fn resolver() -> (InMemoryTokenResolver<User>, TestClock) {
    let clock = TestClock::default();
    (InMemoryTokenResolver::with_clock(clock.source()), clock)
}

async fn resolve(r: &InMemoryTokenResolver<User>, token: &str) -> Option<(i64, Caller)> {
    r.resolve(token).await.unwrap().map(|(u, c)| (u.id, c))
}

#[test]
fn a_token_is_64_hex_characters_and_unique() {
    let (r, _) = resolver();
    let a = r.issue(user(1), "cli", None);
    let b = r.issue(user(1), "cli", None);
    assert_eq!(a.len(), 64);
    assert!(
        a.chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    );
    assert_ne!(a, b);
}

#[test]
fn only_the_hash_is_stored() {
    let (r, _) = resolver();
    let token = r.issue(user(1), "cli", None);
    let hashes = r.token_hashes();
    assert_eq!(hashes.len(), 1);
    assert!(hashes.contains(&hash_token(&token)));
    assert!(!hashes.contains(&token));
    assert_eq!(
        hash_token("abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[tokio::test]
async fn a_token_resolves_to_its_user_and_caller() {
    let (r, _) = resolver();
    let cli = r.issue(user(1), "cli", None);
    let http = r.issue(user(2), "http", None);
    assert_eq!(resolve(&r, &cli).await, Some((1, Caller::Cli)));
    assert_eq!(resolve(&r, &http).await, Some((2, Caller::Http)));
    assert_eq!(resolve(&r, "unknown").await, None);
    assert_eq!(resolve(&r, "").await, None);
}

#[tokio::test]
async fn a_row_with_another_caller_never_resolves() {
    let (r, _) = resolver();
    let mut callers = vec![
        "artisan", "web", "job", "agent", "AGENT", "admin", "CLI", "MCP", "",
    ];
    if !cfg!(feature = "mcp") {
        callers.push("mcp");
    }
    for caller in callers {
        let token = r.issue(user(1), caller, None);
        assert_eq!(resolve(&r, &token).await, None, "{caller}");
    }
}

#[tokio::test]
async fn a_token_stops_resolving_at_its_expiry() {
    let (r, clock) = resolver();
    let token = r.issue(user(1), "cli", Some(clock.now() + Duration::from_secs(10)));
    assert!(resolve(&r, &token).await.is_some());
    clock.advance(Duration::from_secs(10));
    assert_eq!(resolve(&r, &token).await, None);
}

#[tokio::test]
async fn a_revoked_token_never_resolves() {
    let r = InMemoryTokenResolver::<User>::new();
    let token = r.issue(user(1), "cli", None);
    let other = r.issue(user(1), "cli", None);
    r.revoke(&token);
    r.revoke("never-issued");
    assert_eq!(resolve(&r, &token).await, None);
    assert!(resolve(&r, &other).await.is_some());
    let default = InMemoryTokenResolver::<User>::default();
    assert!(default.token_hashes().is_empty());
}

#[tokio::test]
async fn a_real_clock_honours_a_past_expiry() {
    let r = InMemoryTokenResolver::<User>::new();
    let past = r.issue(
        user(1),
        "cli",
        Some(SystemTime::now() - Duration::from_secs(1)),
    );
    assert_eq!(resolve(&r, &past).await, None);
    let shared: Arc<dyn TokenResolver<User>> = Arc::new(r);
    assert!(shared.resolve("x").await.unwrap().is_none());
}
