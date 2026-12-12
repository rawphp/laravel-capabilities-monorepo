//! Wire error codes, the failure an invocation returns, and the errors capabilities, stores and
//! boot raise.

use std::fmt;

use serde::{Deserialize, Serialize};

/// A v1 wire error code. Each code fixes its HTTP status, CLI exit code and retry hint, as
/// `contract/wire/v1/error-codes.json` lists them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    ValidationFailed,
    Unauthenticated,
    Forbidden,
    SelfDelete,
    ApprovalRequired,
    DomainError,
    ConfirmationFailed,
    RateLimited,
    Conflict,
    LastSuperAdmin,
    NotFound,
    NotConfigured,
    NotSupported,
    OutputInvalid,
    Internal,
    AuditFailed,
    NotRunnable,
    Gone,
    CapabilityNotInProfile,
    Expired,
}

impl ErrorCode {
    /// Every v1 code.
    pub const ALL: [ErrorCode; 20] = [
        ErrorCode::ValidationFailed,
        ErrorCode::Unauthenticated,
        ErrorCode::Forbidden,
        ErrorCode::SelfDelete,
        ErrorCode::ApprovalRequired,
        ErrorCode::DomainError,
        ErrorCode::ConfirmationFailed,
        ErrorCode::RateLimited,
        ErrorCode::Conflict,
        ErrorCode::LastSuperAdmin,
        ErrorCode::NotFound,
        ErrorCode::NotConfigured,
        ErrorCode::NotSupported,
        ErrorCode::OutputInvalid,
        ErrorCode::Internal,
        ErrorCode::AuditFailed,
        ErrorCode::NotRunnable,
        ErrorCode::Gone,
        ErrorCode::CapabilityNotInProfile,
        ErrorCode::Expired,
    ];

    /// The wire name.
    pub const fn as_str(self) -> &'static str {
        self.row().0
    }

    /// The default HTTP status.
    pub const fn http_status(self) -> u16 {
        self.row().1
    }

    /// The exit code the CLI uses.
    pub const fn cli_exit(self) -> u8 {
        self.row().2
    }

    /// Whether a new request may succeed where this one failed. When the failure is an outcome
    /// of `run` stored on an idempotency key, a retry under that key replays it and does not run
    /// the capability again, so only a fresh key runs it again. A stored `internal` failure's
    /// message says so, and says to check first, since the failure may have come after a write.
    pub const fn retryable(self) -> bool {
        self.row().3
    }

    const fn row(self) -> (&'static str, u16, u8, bool) {
        match self {
            ErrorCode::ValidationFailed => ("validation_failed", 422, 2, false),
            ErrorCode::Unauthenticated => ("unauthenticated", 401, 3, false),
            ErrorCode::Forbidden => ("forbidden", 403, 3, false),
            ErrorCode::SelfDelete => ("self_delete", 403, 3, false),
            ErrorCode::ApprovalRequired => ("approval_required", 202, 4, false),
            ErrorCode::DomainError => ("domain_error", 422, 5, false),
            ErrorCode::ConfirmationFailed => ("confirmation_failed", 422, 5, false),
            ErrorCode::RateLimited => ("rate_limited", 429, 6, true),
            ErrorCode::Conflict => ("conflict", 409, 5, false),
            ErrorCode::LastSuperAdmin => ("last_super_admin", 409, 5, false),
            ErrorCode::NotFound => ("not_found", 404, 5, false),
            ErrorCode::NotConfigured => ("not_configured", 501, 5, false),
            ErrorCode::NotSupported => ("not_supported", 501, 5, false),
            ErrorCode::OutputInvalid => ("output_invalid", 500, 5, false),
            ErrorCode::Internal => ("internal", 500, 1, true),
            ErrorCode::AuditFailed => ("audit_failed", 500, 1, false),
            ErrorCode::NotRunnable => ("not_runnable", 500, 1, false),
            ErrorCode::Gone => ("gone", 410, 5, false),
            ErrorCode::CapabilityNotInProfile => ("capability_not_in_profile", 403, 3, false),
            ErrorCode::Expired => ("expired", 410, 5, false),
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One problem with one field. `field` is a dotted path such as `lines.1.amount`, or `(root)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Violation {
    pub field: String,
    pub message: String,
}

impl Violation {
    pub fn new(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            field: field.into(),
            message: message.into(),
        }
    }
}

/// Why an invocation did not succeed: the `error` object of the wire envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    pub code: ErrorCode,
    pub message: String,
    pub http_status: u16,
    pub retryable: bool,
    pub violations: Vec<Violation>,
}

impl Failure {
    /// A failure with the status and retry hint the code fixes, and no violations.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            http_status: code.http_status(),
            retryable: code.retryable(),
            violations: Vec::new(),
        }
    }

    pub fn with_retryable(mut self, retryable: bool) -> Self {
        self.retryable = retryable;
        self
    }

    pub fn with_violations(mut self, violations: Vec<Violation>) -> Self {
        self.violations = violations;
        self
    }

    /// The exit code the CLI uses for this failure.
    pub fn cli_exit(&self) -> u8 {
        self.code.cli_exit()
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for Failure {}

/// The message a caller sees for an `internal` failure that wrote nothing: one raised before
/// `run`, or by a read-only `run`. The detail goes only to the log.
pub(crate) const INTERNAL_MESSAGE: &str = "The request could not be completed. Retry later.";

/// The message of an unkeyed `internal` failure from a mutating `run`, which may have come after
/// `run` wrote something.
pub(crate) const RUN_INTERNAL_MESSAGE: &str =
    "The request could not be completed and may have partly run. Check before retrying.";

/// The message of an `internal` failure stored on an idempotency key. That key replays it and
/// never runs `run` again, so only a new key runs it again. The failure may have come after
/// `run` wrote something, so the message says to check first.
pub(crate) const STORED_INTERNAL_MESSAGE: &str = "The request could not be completed and may have partly run. Check before retrying with a new idempotency key.";

/// Log an internal failure's detail at error level and return the generic failure.
pub(crate) fn internal_failure(capability: Option<&str>, details: impl fmt::Display) -> Failure {
    match capability {
        Some(capability) => tracing::error!(
            target: "capabilities",
            capability,
            error = %details,
            "capability invocation failed"
        ),
        None => {
            tracing::error!(target: "capabilities", error = %details, "capability invocation failed")
        }
    }
    Failure::new(ErrorCode::Internal, INTERNAL_MESSAGE)
}

impl Failure {
    /// The failure for a `DomainError` from `run`. Copies the code, status, message and
    /// violations. An `internal` error is the exception: its message is logged at error level,
    /// with the capability's name when there is one, and the failure carries the generic message
    /// and no violations, because they may repeat the detail.
    pub(crate) fn from_domain(error: DomainError, capability: Option<&str>) -> Self {
        if error.code == ErrorCode::Internal {
            return internal_failure(capability, error.message);
        }
        Self {
            code: error.code,
            message: error.message,
            http_status: error.http_status,
            retryable: error.code.retryable(),
            violations: error.violations,
        }
    }
}

impl From<DomainError> for Failure {
    /// Copies the code, status, message and violations. An `internal` error is the exception: its
    /// message is logged at error level, and the failure carries the generic message and no
    /// violations, because they may repeat the detail.
    fn from(error: DomainError) -> Self {
        Self::from_domain(error, None)
    }
}

/// The failure a capability's `run` may return. Only the D-018 domain codes and `internal` are
/// reachable: `domain_error` (422, or 409 through [`DomainError::with_conflict_status`]),
/// `not_found`, `conflict`, and `internal` (500, retryable) for an infrastructure failure whose
/// message goes only to the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomainError {
    code: ErrorCode,
    http_status: u16,
    message: String,
    violations: Vec<Violation>,
}

impl DomainError {
    fn with_code(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            http_status: code.http_status(),
            message: message.into(),
            violations: Vec::new(),
        }
    }

    /// `domain_error`, 422.
    pub fn new(message: impl Into<String>) -> Self {
        Self::with_code(ErrorCode::DomainError, message)
    }

    /// `not_found`, 404.
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::with_code(ErrorCode::NotFound, message)
    }

    /// `conflict`, 409.
    pub fn conflict(message: impl Into<String>) -> Self {
        Self::with_code(ErrorCode::Conflict, message)
    }

    /// `internal`, 500 and retryable: an infrastructure failure, such as a database that does
    /// not answer. The message is logged at error level, and violations added to it are dropped
    /// too. The outcome is stored on the idempotency key and replayed like any other. From a
    /// mutating capability, a keyed caller sees "The request could not be completed and may have
    /// partly run. Check before retrying with a new idempotency key." and an unkeyed caller, whose
    /// outcome is not stored, sees "The request could not be completed and may have partly run.
    /// Check before retrying." From a read-only capability, which wrote nothing, the caller sees
    /// "The request could not be completed. Retry later."
    pub fn internal(message: impl Into<String>) -> Self {
        Self::with_code(ErrorCode::Internal, message)
    }

    /// Answer a `domain_error` with 409 instead of 422. Other codes keep their status.
    pub fn with_conflict_status(mut self) -> Self {
        if self.code == ErrorCode::DomainError {
            self.http_status = 409;
        }
        self
    }

    pub fn with_violations(mut self, violations: Vec<Violation>) -> Self {
        self.violations = violations;
        self
    }

    pub fn code(&self) -> ErrorCode {
        self.code
    }

    pub fn http_status(&self) -> u16 {
        self.http_status
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn violations(&self) -> &[Violation] {
        &self.violations
    }
}

impl fmt::Display for DomainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for DomainError {}

/// Why the registry refused to boot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BootError {
    /// Two capabilities share a name.
    DuplicateName(String),
    /// A name is not `[a-z0-9][a-z0-9-]*`.
    InvalidName(String),
    /// A name is one the API routes use.
    ReservedName(String),
    /// The config names a surface the crate does not have.
    UnknownSurface(String),
    /// A capability's input or output schema does not compile.
    InvalidSchema {
        capability: String,
        schema: &'static str,
        message: String,
    },
}

impl fmt::Display for BootError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BootError::DuplicateName(name) => {
                write!(f, "capability \"{name}\" is registered twice")
            }
            BootError::InvalidName(name) => write!(
                f,
                "capability name \"{name}\" must match [a-z0-9][a-z0-9-]*"
            ),
            BootError::ReservedName(name) => write!(
                f,
                "capability name \"{name}\" is reserved by the capability API"
            ),
            BootError::UnknownSurface(name) => write!(
                f,
                "unknown surface \"{name}\" in config; known surfaces are {}",
                crate::surface::known_surfaces()
            ),
            BootError::InvalidSchema {
                capability,
                schema,
                message,
            } => write!(
                f,
                "capability \"{capability}\" has an {schema} schema that does not compile: {message}"
            ),
        }
    }
}

impl std::error::Error for BootError {}

/// A store or resolver could not do its job. Its message goes to the log, never to the caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreError(String);

impl StoreError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for StoreError {}
