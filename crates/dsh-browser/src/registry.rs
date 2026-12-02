//! Exclusive provider-name registration for browser use and computer use.
//!
//! Port of `packages/browser-use/browser-use/src/index.ts` and
//! `packages/computer-use/computer-use/src/index.ts`. Each service owns one
//! provider slot: a second registration fails even when it repeats the current
//! name, and the returned registration releases the slot when disposed. The name
//! is the provider's own identity (`playwright-mcp`, `chrome-devtools-mcp`,
//! `stagehand-native`, `cua-macos`, `cua-windows`, …) and appears verbatim in the
//! ownership diagnostics.

use crate::error::BrowserSessionError;
use std::sync::{Arc, Mutex, MutexGuard};

/// Kind of registration slot, so the duplicate text names the right service.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SlotKind {
    BrowserUse,
    ComputerUse,
}

impl SlotKind {
    fn duplicate(self, registered: &str) -> String {
        match self {
            Self::BrowserUse => {
                format!("browser use provider \"{registered}\" is already registered")
            }
            Self::ComputerUse => {
                format!("computer use provider \"{registered}\" is already registered")
            }
        }
    }
}

/// One provider slot shared by a service and its cancellable registrations.
#[derive(Debug)]
struct Slot {
    kind: SlotKind,
    name: Mutex<Option<String>>,
}

impl Slot {
    fn new(kind: SlotKind) -> Self {
        Self {
            kind,
            name: Mutex::new(None),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Option<String>> {
        // A poisoned slot still holds the exclusive truth; recovering is the
        // only behavior that keeps "one provider" intact.
        self.name
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn provider_name(&self) -> Option<String> {
        self.lock().clone()
    }

    fn register(self: &Arc<Self>, name: &str) -> Result<Registration, BrowserSessionError> {
        let mut slot = self.lock();
        if let Some(registered) = slot.as_deref() {
            return Err(BrowserSessionError::new(
                "BROWSER_LOCKED",
                self.kind.duplicate(registered),
            ));
        }
        *slot = Some(name.to_owned());
        Ok(Registration {
            slot: Arc::clone(self),
            name: name.to_owned(),
            released: false,
        })
    }
}

/// One exclusive registration; dropping it or calling [`Self::dispose`] releases
/// the slot.
#[derive(Debug)]
pub struct Registration {
    slot: Arc<Slot>,
    name: String,
    released: bool,
}

impl Registration {
    /// The registered provider name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Release this exact registration. Idempotent: a second call is a no-op, so
    /// a disposal path can run at both owner teardown and drop.
    pub fn dispose(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        let mut slot = self.slot.lock();
        if slot.as_deref() == Some(self.name.as_str()) {
            *slot = None;
        }
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.dispose();
    }
}

/// The browser-use service: one optional provider registration.
#[derive(Debug)]
pub struct BrowserUseRegistry {
    slot: Arc<Slot>,
}

impl Default for BrowserUseRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl BrowserUseRegistry {
    /// Build an empty service.
    #[must_use]
    pub fn new() -> Self {
        Self {
            slot: Arc::new(Slot::new(SlotKind::BrowserUse)),
        }
    }

    /// Name of the registered provider, including while its resources are
    /// closing.
    #[must_use]
    pub fn provider_name(&self) -> Option<String> {
        self.slot.provider_name()
    }

    /// Reserve the sole provider slot until the contribution is disposed.
    ///
    /// A second registration fails even when it repeats the current name.
    pub fn register(&self, name: &str) -> Result<Registration, BrowserSessionError> {
        self.slot.register(name)
    }
}

/// The computer-use service: one optional provider registration.
#[derive(Debug)]
pub struct ComputerUseRegistry {
    slot: Arc<Slot>,
}

impl Default for ComputerUseRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ComputerUseRegistry {
    /// Build an empty service.
    #[must_use]
    pub fn new() -> Self {
        Self {
            slot: Arc::new(Slot::new(SlotKind::ComputerUse)),
        }
    }

    /// Name of the registered provider, including while its resources are
    /// closing.
    #[must_use]
    pub fn provider_name(&self) -> Option<String> {
        self.slot.provider_name()
    }

    /// Reserve the sole provider slot until the contribution is disposed.
    pub fn register(&self, name: &str) -> Result<Registration, BrowserSessionError> {
        self.slot.register(name)
    }
}

/// Alias kept for the browser service's registration.
pub type BrowserRegistration = Registration;
/// Alias kept for the computer service's registration.
pub type ComputerRegistration = Registration;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_slot_is_exclusive_and_releases_on_dispose() {
        let registry = BrowserUseRegistry::new();
        assert_eq!(registry.provider_name(), None);
        let mut registration = registry.register("playwright-mcp").expect("first");
        assert_eq!(registry.provider_name().as_deref(), Some("playwright-mcp"));

        let repeated = registry
            .register("playwright-mcp")
            .expect_err("repeating the same name fails");
        assert_eq!(
            repeated.message,
            "browser use provider \"playwright-mcp\" is already registered"
        );
        let other = registry
            .register("stagehand-native")
            .expect_err("another provider fails");
        assert!(other.message.contains("playwright-mcp"));

        registration.dispose();
        assert_eq!(registry.provider_name(), None);
        // Disposal is idempotent.
        registration.dispose();
        let next = registry
            .register("stagehand-native")
            .expect("after release");
        assert_eq!(next.name(), "stagehand-native");
    }

    #[test]
    fn dropping_the_registration_releases_the_slot() {
        let registry = BrowserUseRegistry::new();
        {
            let _registration = registry.register("playwright-mcp").expect("first");
            assert!(registry.provider_name().is_some());
        }
        assert_eq!(registry.provider_name(), None);
        assert!(registry.register("playwright-mcp").is_ok());
    }

    #[test]
    fn computer_slot_uses_its_own_duplicate_text() {
        let registry = ComputerUseRegistry::new();
        let _first = registry.register("cua-windows").expect("first");
        let second = registry.register("cua-windows").expect_err("duplicate");
        assert_eq!(
            second.message,
            "computer use provider \"cua-windows\" is already registered"
        );
    }
}
