//! Native Windows HID (`HidUsb`) transport backed by `hidapi`'s pure-Rust `windows-native` backend.
//!
//! Works out of the box with Windows' built-in HID driver (no driver replacement, no C compiler,
//! and no `unsafe` code in this repository — `hidapi` encapsulates the `unsafe` Win32 FFI calls
//! internally).
//!
//! Note: Windows `HidUsb` does not expose raw EP0 `SET_IDLE` (treated as a no-op) and enforces
//! the HID descriptor's Feature report length (`64` bytes on `1462:1565`), so Music mode's
//! 65-byte `GET_REPORT(0x0302)` is unsupported on Windows.

use super::TransportError;

fn validate_feature_report_w_value(
    w_value: u16,
    expected_report_id: Option<u8>,
) -> Result<u8, TransportError> {
    let report_type = (w_value >> 8) as u8;
    let report_id = (w_value & 0xff) as u8;
    if report_type != 0x03 {
        return Err(TransportError::HidError(format!(
            "Expected HID Feature report type (0x03), got 0x{report_type:02x} (wValue=0x{w_value:04x})"
        )));
    }
    if let Some(expected_id) = expected_report_id {
        if report_id != expected_id {
            return Err(TransportError::HidError(format!(
                "Report ID mismatch: wValue=0x{w_value:04x} specifies 0x{report_id:02x}, payload[0] is 0x{expected_id:02x}"
            )));
        }
    }
    Ok(report_id)
}

fn validate_feature_get_length(
    requested: usize,
    feature_report_len: usize,
) -> Result<(), TransportError> {
    if requested == 0 {
        return Err(TransportError::HidError(
            "GET_REPORT length must be at least 1 byte".to_string(),
        ));
    }
    if requested > feature_report_len {
        return Err(TransportError::Unsupported(format!(
            "native Windows HID supports feature reports up to {feature_report_len} bytes, but {requested} bytes were requested (e.g. Music mode 65-byte GET_REPORT)"
        )));
    }
    Ok(())
}

#[cfg(target_os = "windows")]
mod native {
    use std::thread;
    use std::time::Duration;

    use hidapi::{HidApi, HidDevice};

    use super::{validate_feature_get_length, validate_feature_report_w_value};
    use crate::hid::protocol::{PRODUCT_ID, REPORT_LEN, VENDOR_ID};
    use crate::hid::transport::{HidControlTransport, TransportError};

    /// Vendor-defined HID Usage Page declared by the MSI Creator A16 AI+ RGB controller.
    const VENDOR_USAGE_PAGE: u16 = 0x00ff;

    /// Native Windows HID (`HidUsb`) transport using `hidapi` (`windows-native`).
    pub struct WindowsHidTransport {
        device: HidDevice,
    }

    impl WindowsHidTransport {
        /// Locates the vendor-defined HID collection for `0x1462:0x1565` and opens it for Feature reports.
        pub fn open() -> Result<Self, TransportError> {
            let api = HidApi::new().map_err(|e| TransportError::HidError(e.to_string()))?;
            let device_info = api
                .device_list()
                .find(|d| {
                    d.vendor_id() == VENDOR_ID
                        && d.product_id() == PRODUCT_ID
                        && d.usage_page() == VENDOR_USAGE_PAGE
                })
                .ok_or(TransportError::DeviceNotFound(VENDOR_ID, PRODUCT_ID))?;

            let device = device_info.open_device(&api).map_err(|e| {
                TransportError::HidError(format!(
                    "Found MSI RGB Keyboard (0x{VENDOR_ID:04x}:0x{PRODUCT_ID:04x}) but failed to open HID device: {e}"
                ))
            })?;

            Ok(Self { device })
        }
    }

    impl HidControlTransport for WindowsHidTransport {
        fn set_idle(&mut self) -> Result<(), TransportError> {
            // Windows `HidUsb` manages interrupt report idling internally and does not expose EP0 `SET_IDLE`.
            Ok(())
        }

        fn set_report(
            &mut self,
            w_value: u16,
            payload: &[u8; REPORT_LEN],
        ) -> Result<(), TransportError> {
            validate_feature_report_w_value(w_value, Some(payload[0]))?;

            self.device.send_feature_report(payload).map_err(|e| {
                TransportError::HidError(format!(
                    "send_feature_report(wValue=0x{w_value:04x}) failed: {e}"
                ))
            })
        }

        fn get_report(&mut self, w_value: u16, length: u16) -> Result<Vec<u8>, TransportError> {
            let report_id = validate_feature_report_w_value(w_value, None)?;
            let requested = usize::from(length);
            validate_feature_get_length(requested, REPORT_LEN)?;

            let mut buf = vec![0u8; requested];
            buf[0] = report_id;

            let actual = self.device.get_feature_report(&mut buf).map_err(|e| {
                TransportError::HidError(format!(
                    "get_feature_report(wValue=0x{w_value:04x}, length={requested}) failed: {e}"
                ))
            })?;

            if actual != requested {
                return Err(TransportError::ReadbackLengthMismatch {
                    expected: requested,
                    actual,
                });
            }
            Ok(buf)
        }

        fn sleep(&mut self, duration: Duration) {
            thread::sleep(duration);
        }
    }
}

#[cfg(target_os = "windows")]
pub use native::WindowsHidTransport;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hid::protocol::{
        MUSIC_READBACK_LEN, REPORT_LEN, WVALUE_REPORT_ID_1, WVALUE_REPORT_ID_2,
    };

    #[test]
    fn test_validate_feature_report_w_value() {
        assert_eq!(
            validate_feature_report_w_value(WVALUE_REPORT_ID_1, Some(0x01)).unwrap(),
            0x01
        );
        assert_eq!(
            validate_feature_report_w_value(WVALUE_REPORT_ID_2, None).unwrap(),
            0x02
        );
        assert!(matches!(
            validate_feature_report_w_value(0x0201, Some(0x01)),
            Err(TransportError::HidError(_))
        ));
        assert!(matches!(
            validate_feature_report_w_value(WVALUE_REPORT_ID_2, Some(0x01)),
            Err(TransportError::HidError(_))
        ));
    }

    #[test]
    fn test_validate_feature_get_length() {
        assert!(validate_feature_get_length(REPORT_LEN, REPORT_LEN).is_ok());
        assert!(matches!(
            validate_feature_get_length(0, REPORT_LEN),
            Err(TransportError::HidError(_))
        ));
        assert!(matches!(
            validate_feature_get_length(MUSIC_READBACK_LEN, REPORT_LEN),
            Err(TransportError::Unsupported(_))
        ));
    }
}
