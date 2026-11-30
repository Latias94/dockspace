//! Bounds for native ingress and synchronous resource ownership.

use dockspace::runtime::native::NativeInputStorageLimit;

use crate::{NativeRuntimeError, error::NativeHostProtocolError};

/// Limits core input backing and the number of live native resources and close requests.
#[derive(Debug, Clone, Copy)]
pub struct NativeStorageLimit {
    pub(crate) input: NativeInputStorageLimit,
    pub(crate) resource_slots: usize,
    pub(crate) close_slots: usize,
    byte_limit: usize,
    reserved: usize,
}

impl NativeStorageLimit {
    /// Selects bounds for core ingress, physical window owners and simultaneous close requests.
    ///
    /// The byte allowance covers core input backing. Window and close owners have independent
    /// count limits. A replacement press requires two ingress slots for its atomic restart.
    pub fn new(
        input: NativeInputStorageLimit,
        byte_limit: usize,
        resource_slots: usize,
        close_slots: usize,
    ) -> Result<Self, NativeRuntimeError> {
        let producer = input
            .producer_storage_limit()
            .ok_or(NativeHostProtocolError::NativeOwnerStorageConfiguration)?;
        let reports = input
            .report_storage_limit()
            .ok_or(NativeHostProtocolError::NativeOwnerStorageConfiguration)?;
        if input.record_slots().get() < 2 {
            return Err(NativeHostProtocolError::NativeOwnerStorageConfiguration.into());
        }
        let reserved = input
            .byte_limit()
            .checked_add(producer.byte_limit())
            .and_then(|size| size.checked_add(reports.byte_limit()))
            .filter(|&size| size <= byte_limit)
            .ok_or(NativeHostProtocolError::InputStorageUnavailable)?;
        Ok(Self {
            input,
            resource_slots,
            close_slots,
            byte_limit,
            reserved,
        })
    }

    /// Returns the selected input backing limit.
    pub const fn byte_limit(self) -> usize {
        self.byte_limit
    }

    /// Returns the total input allowance reserved by the three core storage owners.
    pub const fn initial_reserved_bytes(self) -> usize {
        self.reserved
    }

    pub(crate) fn validate_root(self) -> Result<(), NativeRuntimeError> {
        if self.resource_slots == 0 || self.close_slots == 0 {
            return Err(NativeHostProtocolError::NativeOwnerStorageConfiguration.into());
        }
        Ok(())
    }
}
