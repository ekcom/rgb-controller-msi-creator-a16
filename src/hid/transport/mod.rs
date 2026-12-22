mod mock;
#[cfg(not(target_os = "windows"))]
mod nusb;
#[cfg(any(target_os = "windows", test))]
mod windows;

use std::time::Duration;

use thiserror::Error;

use super::protocol::REPORT_LEN;

pub use mock::{MockTransport, RecordedOperation};
#[cfg(not(target_os = "windows"))]
pub use nusb::NusbTransport;
#[cfg(target_os = "windows")]
pub use windows::WindowsHidTransport;

#[derive(Debug, Error)]
pub enum TransportError {
    #[error("Target MSI RGB Keyboard Controller (0x{0:04x}:0x{1:04x}) not found on USB bus")]
    DeviceNotFound(u16, u16),

    #[cfg(not(target_os = "windows"))]
    #[error("USB enumeration or interface error: {0}")]
    UsbError(#[from] ::nusb::Error),

    #[cfg(not(target_os = "windows"))]
    #[error("USB control transfer failed: {0}")]
    TransferError(#[from] ::nusb::transfer::TransferError),

    #[error("Unexpected GET_REPORT readback length: expected {expected} bytes, got {actual}")]
    ReadbackLengthMismatch { expected: usize, actual: usize },

    #[error("Native HID transport error: {0}")]
    HidError(String),

    #[error("Operation unsupported by active transport: {0}")]
    Unsupported(String),

    #[error("Mock transport error: {0}")]
    Mock(String),
}

/// Abstract USB HID Control Endpoint 0 transport interface.
pub trait HidControlTransport {
    /// Issues a USB HID Class-Specific `SET_IDLE` (bRequest = 0x0a, wValue = 0x0000, wLength = 0).
    fn set_idle(&mut self) -> Result<(), TransportError>;

    /// Issues a 64-byte USB HID `SET_REPORT` (bRequest = 0x09) to `wValue` (0x0301 or 0x0302).
    fn set_report(
        &mut self,
        w_value: u16,
        payload: &[u8; REPORT_LEN],
    ) -> Result<(), TransportError>;

    /// Issues a USB HID `GET_REPORT` (bRequest = 0x01) from `wValue` (0x0301 or 0x0302)
    /// with the specified `length` (64 bytes for standard commands, 65 bytes for Music mode).
    fn get_report(&mut self, w_value: u16, length: u16) -> Result<Vec<u8>, TransportError>;

    /// Sleeps for the specified protocol delay (no-op or recorded in unit tests).
    fn sleep(&mut self, duration: Duration);
}
