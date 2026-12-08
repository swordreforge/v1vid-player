//! `IMMNotificationClient`: turns endpoint changes into monitor wakeups.
//!
//! The callback runs on a COM worker thread, so it does nothing but send a
//! coalesced unit to a bounded channel. The monitor thread owns the COM
//! apartment, the enumerator and the interface's lifetime.

#![allow(non_snake_case)]

use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::time::Duration;

use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::{
    DEVICE_STATE, EDataFlow, ERole, IMMDeviceEnumerator, IMMNotificationClient,
    IMMNotificationClient_Impl, eMultimedia, eRender,
};
use windows::core::{PCWSTR, Result as ComResult};

use crate::error::{Error, Result};

#[windows::core::implement(IMMNotificationClient)]
struct Client {
    wake: SyncSender<()>,
}

impl Client {
    fn signal(&self) {
        // Capacity one: a burst of endpoint events only needs one tick.
        let _ = self.wake.try_send(());
    }
}

impl IMMNotificationClient_Impl for Client_Impl {
    fn OnDeviceStateChanged(&self, _device: &PCWSTR, _state: DEVICE_STATE) -> ComResult<()> {
        self.signal();
        Ok(())
    }

    fn OnDeviceAdded(&self, _device: &PCWSTR) -> ComResult<()> {
        self.signal();
        Ok(())
    }

    fn OnDeviceRemoved(&self, _device: &PCWSTR) -> ComResult<()> {
        self.signal();
        Ok(())
    }

    fn OnDefaultDeviceChanged(
        &self,
        flow: EDataFlow,
        role: ERole,
        _device: &PCWSTR,
    ) -> ComResult<()> {
        if flow == eRender && role == eMultimedia {
            self.signal();
        }
        Ok(())
    }

    fn OnPropertyValueChanged(&self, _device: &PCWSTR, _key: &PROPERTYKEY) -> ComResult<()> {
        self.signal();
        Ok(())
    }
}

/// A registered notification client. Dropping it unregisters the callback
/// before COM teardown; the monitor thread must keep its apartment alive for
/// at least as long.
pub(crate) struct Notification {
    enumerator: IMMDeviceEnumerator,
    client: IMMNotificationClient,
    wake: Receiver<()>,
}

impl Notification {
    pub(crate) fn register(enumerator: &IMMDeviceEnumerator) -> Result<Self> {
        let (wake, events) = sync_channel(1);
        let client: IMMNotificationClient = Client { wake }.into();

        unsafe { enumerator.RegisterEndpointNotificationCallback(&client) }.map_err(|error| {
            Error::Audio(format!("RegisterEndpointNotificationCallback: {error}"))
        })?;

        Ok(Self {
            enumerator: enumerator.clone(),
            client,
            wake: events,
        })
    }

    /// Waits for an endpoint event or the timeout, whichever comes first.
    pub(crate) fn wait(&self, timeout: Duration) {
        match self.wake.recv_timeout(timeout) {
            Ok(()) | Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => {}
        }
    }
}

impl Drop for Notification {
    fn drop(&mut self) {
        let _ = unsafe {
            self.enumerator
                .UnregisterEndpointNotificationCallback(&self.client)
        };
    }
}
