//! Rust-hosted services reachable from plugins through `service/invoke`.
//!
//! The sidecar never learns a service's Rust type: a plugin calls
//! `ctx.bridge.callService(name, method, args)` (or a proxied `ctx.get(name)`),
//! the sidecar sends a request, and an implementor of [`ServiceHost`] answers
//! with a JSON value or a [`ServiceError`].

use async_trait::async_trait;
use serde_json::Value;

use crate::error::ServiceError;

/// One host-side service dispatcher.
#[async_trait]
pub trait ServiceHost: Send + Sync {
    /// Run one method.
    ///
    /// # Errors
    /// Returns a coded [`ServiceError`] for an unknown service or method, and
    /// whatever the service implementation reports.
    async fn invoke(
        &self,
        service: &str,
        method: &str,
        args: &[Value],
    ) -> Result<Value, ServiceError>;
}

/// A host with no services: every `service/invoke` fails with `SERVICE_NOT_FOUND`.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoServices;

#[async_trait]
impl ServiceHost for NoServices {
    async fn invoke(
        &self,
        service: &str,
        _method: &str,
        _args: &[Value],
    ) -> Result<Value, ServiceError> {
        Err(ServiceError::not_found(service))
    }
}
