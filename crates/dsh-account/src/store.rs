//! The credential-record seam the account grant and device identity are stored
//! through.
//!
//! Port of the three `ctx.credentials` record operations the oracle's account
//! service calls: `readRecord`, `modifyRecord` (its only write path), and
//! `deleteRecord`. [`GrantStore`] is the same narrow trio over
//! [`dsh_credentials::LocalCredentialProvider`], whose `modify_record` is already
//! a serialized read-modify-write under the cross-process writer lock, so a
//! second host sharing the store cannot lose the device identity.

use std::sync::Mutex;

use dsh_credentials::{
    CredentialKey, CredentialRecord, CredentialRecordInfo, CredentialsError,
    LocalCredentialProvider,
};

/// The record operations one account service needs from the credential store.
pub trait GrantStore: Send + Sync {
    /// Read one stored record; the payload comes back exactly as its owner wrote it.
    ///
    /// # Errors
    ///
    /// Propagates a store read failure.
    fn read_record(
        &self,
        key: &CredentialKey,
    ) -> Result<Option<CredentialRecord>, CredentialsError>;

    /// Describe one record without exposing its value.
    ///
    /// # Errors
    ///
    /// Propagates a store read failure.
    fn describe_record(
        &self,
        key: &CredentialKey,
    ) -> Result<CredentialRecordInfo, CredentialsError>;

    /// Serialized read-modify-write over one record: the only write path.
    ///
    /// `mutate` sees the record as it stands at the moment the write is
    /// exclusive; returning `None` leaves the entry untouched.
    ///
    /// # Errors
    ///
    /// Propagates a store write failure.
    fn modify_record(
        &self,
        key: &CredentialKey,
        mutate: &mut dyn FnMut(Option<&CredentialRecord>) -> Option<CredentialRecord>,
    ) -> Result<Option<CredentialRecord>, CredentialsError>;

    /// Remove one record; removing an absent record is a no-op.
    ///
    /// # Errors
    ///
    /// Propagates a store write failure.
    fn delete_record(&self, key: &CredentialKey) -> Result<(), CredentialsError>;
}

impl GrantStore for Mutex<LocalCredentialProvider> {
    fn read_record(
        &self,
        key: &CredentialKey,
    ) -> Result<Option<CredentialRecord>, CredentialsError> {
        Ok(self
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .read_record(key))
    }

    fn describe_record(
        &self,
        key: &CredentialKey,
    ) -> Result<CredentialRecordInfo, CredentialsError> {
        Ok(self
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .describe_record(key))
    }

    fn modify_record(
        &self,
        key: &CredentialKey,
        mutate: &mut dyn FnMut(Option<&CredentialRecord>) -> Option<CredentialRecord>,
    ) -> Result<Option<CredentialRecord>, CredentialsError> {
        let mut provider = self
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        provider.modify_record(key, |current| Ok(mutate(current)))
    }

    fn delete_record(&self, key: &CredentialKey) -> Result<(), CredentialsError> {
        let mut provider = self
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        provider.delete_record(key)
    }
}
