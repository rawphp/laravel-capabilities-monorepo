//! The crate's error-code map equals `contract/wire/v1/error-codes.json`, code for code.

mod common;

use laravel_capabilities::{DomainError, ErrorCode, Failure};

#[test]
fn error_code_map_equals_the_wire_file() {
    let file = common::read_fixture("error-codes.json");
    let file = file.as_object().expect("error-codes.json is an object");

    assert_eq!(
        ErrorCode::ALL.len(),
        file.len(),
        "the map and the file name the same codes"
    );
    for code in ErrorCode::ALL {
        let row = file
            .get(code.as_str())
            .unwrap_or_else(|| panic!("{} is not in error-codes.json", code.as_str()));
        assert_eq!(
            u64::from(code.http_status()),
            row["http_status"],
            "{} http_status",
            code.as_str()
        );
        assert_eq!(
            u64::from(code.cli_exit()),
            row["cli_exit"],
            "{} cli_exit",
            code.as_str()
        );
        assert_eq!(
            code.retryable(),
            row["retryable"],
            "{} retryable",
            code.as_str()
        );
    }
}

#[test]
fn error_codes_serialize_as_their_wire_names() {
    for code in ErrorCode::ALL {
        assert_eq!(serde_json::to_value(code).unwrap(), code.as_str());
        let back: ErrorCode = serde_json::from_value(serde_json::json!(code.as_str())).unwrap();
        assert_eq!(back, code);
        assert_eq!(code.to_string(), code.as_str());
    }
}

#[test]
fn a_failure_takes_its_defaults_from_the_map() {
    let failure = Failure::new(ErrorCode::Internal, "Something broke.");
    assert_eq!(failure.code, ErrorCode::Internal);
    assert_eq!(failure.http_status, 500);
    assert!(failure.retryable);
    assert_eq!(failure.cli_exit(), 1);
    assert!(failure.violations.is_empty());
    assert_eq!(failure.to_string(), "internal: Something broke.");
}

#[test]
fn domain_errors_are_limited_to_the_d018_codes() {
    let plain = DomainError::new("Out of stock.");
    assert_eq!(plain.code(), ErrorCode::DomainError);
    assert_eq!(plain.http_status(), 422);
    assert_eq!(plain.message(), "Out of stock.");
    assert!(plain.violations().is_empty());

    let as_conflict = DomainError::new("Already shipped.").with_conflict_status();
    assert_eq!(as_conflict.code(), ErrorCode::DomainError);
    assert_eq!(as_conflict.http_status(), 409);

    let missing = DomainError::not_found("No such invoice.");
    assert_eq!(missing.code(), ErrorCode::NotFound);
    assert_eq!(missing.http_status(), 404);
    assert_eq!(
        missing.clone().with_conflict_status().http_status(),
        404,
        "only domain_error may move to 409"
    );

    let conflict = DomainError::conflict("Version mismatch.");
    assert_eq!(conflict.code(), ErrorCode::Conflict);
    assert_eq!(conflict.http_status(), 409);

    let with =
        DomainError::new("Bad lines.").with_violations(vec![laravel_capabilities::Violation::new(
            "lines.0.amount",
            "too large",
        )]);
    assert_eq!(with.violations()[0].field, "lines.0.amount");
    assert_eq!(with.to_string(), "domain_error: Bad lines.");

    let failure = Failure::from(with);
    assert_eq!(failure.code, ErrorCode::DomainError);
    assert_eq!(failure.http_status, 422);
    assert!(!failure.retryable);
    assert_eq!(failure.violations.len(), 1);
}
