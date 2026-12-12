//! The capability trait, the actor it runs for, and the type-erased handler the registry holds.

use std::any::Any;
use std::future::Future;
use std::sync::Arc;

use schemars::JsonSchema;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::BoxFuture;
use crate::error::{DomainError, ErrorCode, Failure, Violation, internal_failure};
use crate::schema;
use crate::surface::{Caller, Surfaces};

/// Who an invocation runs for. The pair (`actor_type`, `actor_id`) scopes idempotency keys.
pub trait Actor: Send + Sync + 'static {
    fn actor_type(&self) -> &str {
        "user"
    }

    fn actor_id(&self) -> String;
}

/// What `authorize` answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Deny,
}

impl Decision {
    pub fn is_allowed(self) -> bool {
        self == Decision::Allow
    }
}

impl From<bool> for Decision {
    fn from(allowed: bool) -> Self {
        if allowed {
            Decision::Allow
        } else {
            Decision::Deny
        }
    }
}

/// The context of one invocation: who, from where, and which capability.
pub struct Invocation<U> {
    user: Arc<U>,
    caller: Caller,
    capability: &'static str,
}

impl<U> Invocation<U> {
    pub(crate) fn new(user: Arc<U>, caller: Caller, capability: &'static str) -> Self {
        Self {
            user,
            caller,
            capability,
        }
    }

    pub fn user(&self) -> &U {
        &self.user
    }

    pub fn caller(&self) -> Caller {
        self.caller
    }

    pub fn capability(&self) -> &str {
        self.capability
    }
}

/// One product operation, defined once. `authorize` has no default: a capability that does not
/// say who may call it does not compile.
pub trait Capability<U: Actor>: Send + Sync + 'static {
    /// The wire name, `[a-z0-9][a-z0-9-]*`.
    const NAME: &'static str;
    /// What the capability does, for catalogs and agents.
    const DESCRIPTION: &'static str;

    type Input: Serialize + DeserializeOwned + JsonSchema + Send + Sync + 'static;
    type Output: Serialize + JsonSchema + Send + 'static;

    /// The surfaces it may be invoked on. The global config can only narrow them.
    fn surfaces() -> Surfaces {
        Surfaces::all()
    }

    /// Whether it changes state. Mutating capabilities take idempotency keys; the rest are
    /// read-only and idempotent in the catalog.
    fn mutates() -> bool {
        true
    }

    fn authorize(
        &self,
        cx: &Invocation<U>,
        input: &Self::Input,
    ) -> impl Future<Output = Decision> + Send;

    fn run(
        &self,
        cx: &Invocation<U>,
        input: Self::Input,
    ) -> impl Future<Output = Result<Self::Output, DomainError>> + Send;
}

/// Typed input that passed deserialization and `authorize`, with the hash idempotency compares.
pub(crate) struct Prepared {
    pub(crate) input: Box<dyn Any + Send>,
    pub(crate) hash: String,
}

/// The registry's view of a capability, with its types erased.
pub(crate) trait ErasedCapability<U>: Send + Sync {
    /// Deserialize the validated input and run `authorize`.
    fn prepare<'a>(
        &'a self,
        cx: &'a Invocation<U>,
        input: Value,
    ) -> BoxFuture<'a, Result<Prepared, Failure>>;

    /// Run with the prepared input and serialize the output.
    fn execute<'a>(
        &'a self,
        cx: &'a Invocation<U>,
        input: Box<dyn Any + Send>,
    ) -> BoxFuture<'a, Result<Value, Failure>>;
}

pub(crate) struct Typed<C>(pub(crate) C);

impl<U: Actor, C: Capability<U>> ErasedCapability<U> for Typed<C> {
    fn prepare<'a>(
        &'a self,
        cx: &'a Invocation<U>,
        input: Value,
    ) -> BoxFuture<'a, Result<Prepared, Failure>> {
        Box::pin(async move {
            let input: C::Input = serde_json::from_value(input).map_err(|e| {
                Failure::new(ErrorCode::ValidationFailed, "The given data was invalid.")
                    .with_violations(vec![Violation::new("(root)", e.to_string())])
            })?;
            if !self.0.authorize(cx, &input).await.is_allowed() {
                return Err(Failure::new(
                    ErrorCode::Forbidden,
                    "This action is unauthorized.",
                ));
            }
            let hash = schema::request_hash(&input).map_err(internal)?;
            Ok(Prepared {
                input: Box::new(input),
                hash,
            })
        })
    }

    fn execute<'a>(
        &'a self,
        cx: &'a Invocation<U>,
        input: Box<dyn Any + Send>,
    ) -> BoxFuture<'a, Result<Value, Failure>> {
        Box::pin(async move {
            let input = input
                .downcast::<C::Input>()
                .map_err(|_| internal("prepared input of another capability"))?;
            let output = self.0.run(cx, *input).await.map_err(|error| {
                if error.code() == ErrorCode::Internal {
                    internal_failure(Some(C::NAME), error.message())
                } else {
                    Failure::from(error)
                }
            })?;
            serde_json::to_value(output).map_err(internal)
        })
    }
}

/// An internal failure whose details stay in the log.
pub(crate) fn internal(details: impl std::fmt::Display) -> Failure {
    internal_failure(None, details)
}
