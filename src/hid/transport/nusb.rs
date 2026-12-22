use std::thread;
use std::time::Duration;

use ::nusb::transfer::{ControlIn, ControlOut, ControlType, Recipient};
use ::nusb::MaybeFuture;

use super::{HidControlTransport, TransportError};
use crate::hid::protocol::{
    HID_REQ_GET_REPORT, HID_REQ_SET_IDLE, HID_REQ_SET_REPORT, INTERFACE_NUMBER, PRODUCT_ID,
    REPORT_LEN, USB_CONTROL_TIMEOUT, VENDOR_ID, WINDEX_INTERFACE_0, WVALUE_SET_IDLE_ALL,
};

/// Direct USB HID Control Endpoint 0 transport using `nusb` (Linux / macOS).
pub struct NusbTransport {
    interface: ::nusb::Interface,
    timeout: Duration,
}

impl NusbTransport {
    /// Locates the MSI Per-Key RGB Keyboard Controller (`0x1462:0x1565`) and claims Interface 0.
    pub fn open() -> Result<Self, TransportError> {
        Self::open_with_timeout(USB_CONTROL_TIMEOUT)
    }

    pub fn open_with_timeout(timeout: Duration) -> Result<Self, TransportError> {
        let devices = ::nusb::list_devices().wait()?;
        let device_info = devices
            .into_iter()
            .find(|d| d.vendor_id() == VENDOR_ID && d.product_id() == PRODUCT_ID)
            .ok_or(TransportError::DeviceNotFound(VENDOR_ID, PRODUCT_ID))?;

        let device = device_info.open().wait()?;
        #[cfg(target_os = "linux")]
        let interface = device.detach_and_claim_interface(INTERFACE_NUMBER).wait()?;
        #[cfg(not(target_os = "linux"))]
        let interface = device.claim_interface(INTERFACE_NUMBER).wait()?;

        Ok(Self { interface, timeout })
    }
}

impl HidControlTransport for NusbTransport {
    fn set_idle(&mut self) -> Result<(), TransportError> {
        self.interface
            .control_out(
                ControlOut {
                    control_type: ControlType::Class,
                    recipient: Recipient::Interface,
                    request: HID_REQ_SET_IDLE,
                    value: WVALUE_SET_IDLE_ALL,
                    index: WINDEX_INTERFACE_0,
                    data: &[],
                },
                self.timeout,
            )
            .wait()?;
        Ok(())
    }

    fn set_report(
        &mut self,
        w_value: u16,
        payload: &[u8; REPORT_LEN],
    ) -> Result<(), TransportError> {
        self.interface
            .control_out(
                ControlOut {
                    control_type: ControlType::Class,
                    recipient: Recipient::Interface,
                    request: HID_REQ_SET_REPORT,
                    value: w_value,
                    index: WINDEX_INTERFACE_0,
                    data: payload,
                },
                self.timeout,
            )
            .wait()?;
        Ok(())
    }

    fn get_report(&mut self, w_value: u16, length: u16) -> Result<Vec<u8>, TransportError> {
        let response = self
            .interface
            .control_in(
                ControlIn {
                    control_type: ControlType::Class,
                    recipient: Recipient::Interface,
                    request: HID_REQ_GET_REPORT,
                    value: w_value,
                    index: WINDEX_INTERFACE_0,
                    length,
                },
                self.timeout,
            )
            .wait()?;

        let expected = usize::from(length);
        if response.len() != expected {
            return Err(TransportError::ReadbackLengthMismatch {
                expected,
                actual: response.len(),
            });
        }
        Ok(response)
    }

    fn sleep(&mut self, duration: Duration) {
        thread::sleep(duration);
    }
}
