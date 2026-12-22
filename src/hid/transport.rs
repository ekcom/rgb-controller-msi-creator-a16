use std::collections::VecDeque;
#[cfg(not(target_os = "windows"))]
use std::thread;
use std::time::Duration;

#[cfg(not(target_os = "windows"))]
use nusb::transfer::{ControlIn, ControlOut, ControlType, Recipient, TransferError};
#[cfg(not(target_os = "windows"))]
use nusb::MaybeFuture;
use thiserror::Error;

#[cfg(target_os = "windows")]
use super::protocol::REPORT_LEN;
#[cfg(not(target_os = "windows"))]
use super::protocol::{
    HID_REQ_GET_REPORT, HID_REQ_SET_IDLE, HID_REQ_SET_REPORT, INTERFACE_NUMBER, PRODUCT_ID,
    REPORT_LEN, USB_CONTROL_TIMEOUT, VENDOR_ID, WINDEX_INTERFACE_0, WVALUE_SET_IDLE_ALL,
};

#[derive(Debug, Error)]
pub enum TransportError {
    #[error("Target MSI RGB Keyboard Controller (0x{0:04x}:0x{1:04x}) not found on USB bus")]
    DeviceNotFound(u16, u16),

    #[cfg(not(target_os = "windows"))]
    #[error("USB enumeration or interface error: {0}")]
    UsbError(#[from] nusb::Error),

    #[cfg(not(target_os = "windows"))]
    #[error("USB control transfer failed: {0}")]
    TransferError(#[from] TransferError),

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

// ============================================================================
// Concrete Hardware Implementation using `nusb` (Linux / macOS)
// ============================================================================

#[cfg(not(target_os = "windows"))]
pub struct NusbTransport {
    interface: nusb::Interface,
    timeout: Duration,
}

#[cfg(not(target_os = "windows"))]
impl NusbTransport {
    /// Locates the MSI Per-Key RGB Keyboard Controller (`0x1462:0x1565`) and claims Interface 0.
    pub fn open() -> Result<Self, TransportError> {
        Self::open_with_timeout(USB_CONTROL_TIMEOUT)
    }

    pub fn open_with_timeout(timeout: Duration) -> Result<Self, TransportError> {
        let devices = nusb::list_devices().wait()?;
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

#[cfg(not(target_os = "windows"))]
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

// ============================================================================
// Feature Report Parameter Validation (shared by native HID backend & tests)
// ============================================================================

#[cfg(any(target_os = "windows", test))]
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

#[cfg(any(target_os = "windows", test))]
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

// ============================================================================
// Concrete Hardware Implementation using Native Windows HID (`HidUsb`)
// ============================================================================

#[cfg(target_os = "windows")]
mod windows_hid {
    use std::io;
    use std::mem;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::ptr;
    use std::thread;
    use std::time::Duration;

    use windows_sys::core::GUID;
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        CM_Get_Device_Interface_ListW, CM_Get_Device_Interface_List_SizeW,
        CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CR_BUFFER_SMALL, CR_SUCCESS,
    };
    use windows_sys::Win32::Devices::HumanInterfaceDevice::{
        HidD_FreePreparsedData, HidD_GetAttributes, HidD_GetFeature, HidD_GetHidGuid,
        HidD_GetPreparsedData, HidD_SetFeature, HidP_GetCaps, HIDD_ATTRIBUTES, HIDP_CAPS,
        HIDP_STATUS_SUCCESS, PHIDP_PREPARSED_DATA,
    };
    use windows_sys::Win32::Foundation::{
        GetLastError, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };

    use super::{
        validate_feature_get_length, validate_feature_report_w_value, HidControlTransport,
        TransportError,
    };
    use crate::hid::protocol::{PRODUCT_ID, REPORT_LEN, VENDOR_ID};

    /// Vendor-defined HID Usage Page declared by the MSI Creator A16 AI+ RGB controller.
    const VENDOR_USAGE_PAGE: u16 = 0x00ff;

    struct PreparsedDataGuard(PHIDP_PREPARSED_DATA);

    impl Drop for PreparsedDataGuard {
        fn drop(&mut self) {
            // SAFETY: `self.0` was returned by a successful `HidD_GetPreparsedData` call.
            unsafe {
                let _ = HidD_FreePreparsedData(self.0);
            }
        }
    }

    /// Native Windows HID (`HidUsb` / `hid.dll`) transport.
    ///
    /// Works out of the box with Windows' built-in HID driver.
    /// Note: Windows `HidUsb` does not expose raw EP0 `SET_IDLE` (treated as a no-op)
    /// and clamps Feature Report sizes to the HID descriptor (`64` bytes on `1462:1565`),
    /// so Music mode's 65-byte `GET_REPORT(0x0302)` is unsupported on Windows.
    pub struct WindowsHidTransport {
        handle: OwnedHandle,
        feature_report_len: usize,
    }

    impl WindowsHidTransport {
        /// Locates the vendor-defined HID collection for `0x1462:0x1565` and opens it for Feature reports.
        pub fn open() -> Result<Self, TransportError> {
            let paths = enumerate_hid_interface_paths()?;
            let mut last_open_err: Option<u32> = None;

            for path in paths {
                // Probe with zero access first so unrelated OS-exclusive HID devices are untouched.
                let Ok(probe) = open_hid_handle(&path, 0) else {
                    continue;
                };

                let Some((vid, pid)) = get_device_attributes(probe.as_raw_handle()) else {
                    continue;
                };
                if vid != VENDOR_ID || pid != PRODUCT_ID {
                    continue;
                }

                let Some((usage_page, feat_len)) = get_collection_caps(probe.as_raw_handle())
                else {
                    continue;
                };
                if usage_page != VENDOR_USAGE_PAGE || feat_len < REPORT_LEN {
                    continue;
                }
                drop(probe);

                match open_hid_handle(&path, GENERIC_READ | GENERIC_WRITE) {
                    Ok(handle) => {
                        return Ok(Self {
                            handle,
                            feature_report_len: feat_len,
                        });
                    }
                    Err(err) => {
                        last_open_err = Some(err);
                    }
                }
            }

            if let Some(err) = last_open_err {
                return Err(TransportError::HidError(format!(
                    "Found MSI RGB Keyboard (0x{VENDOR_ID:04x}:0x{PRODUCT_ID:04x}) but failed to open HID handle: {}",
                    io::Error::from_raw_os_error(err as i32)
                )));
            }

            Err(TransportError::DeviceNotFound(VENDOR_ID, PRODUCT_ID))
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

            let mut buf = vec![0u8; self.feature_report_len];
            buf[..REPORT_LEN].copy_from_slice(payload);

            // SAFETY: `handle` is an open HID device handle and `buf` is valid for `buf.len()` bytes.
            let ok = unsafe {
                HidD_SetFeature(
                    self.handle.as_raw_handle(),
                    buf.as_mut_ptr().cast(),
                    buf.len() as u32,
                )
            };
            if ok == 0 {
                return Err(TransportError::HidError(format!(
                    "HidD_SetFeature(wValue=0x{w_value:04x}) failed: {}",
                    io::Error::last_os_error()
                )));
            }
            Ok(())
        }

        fn get_report(&mut self, w_value: u16, length: u16) -> Result<Vec<u8>, TransportError> {
            let report_id = validate_feature_report_w_value(w_value, None)?;
            let requested = usize::from(length);
            validate_feature_get_length(requested, self.feature_report_len)?;

            let mut buf = vec![0u8; self.feature_report_len];
            buf[0] = report_id;

            // SAFETY: `handle` is an open HID device handle and `buf` is valid for `buf.len()` bytes.
            let ok = unsafe {
                HidD_GetFeature(
                    self.handle.as_raw_handle(),
                    buf.as_mut_ptr().cast(),
                    buf.len() as u32,
                )
            };
            if ok == 0 {
                return Err(TransportError::HidError(format!(
                    "HidD_GetFeature(wValue=0x{w_value:04x}, length={requested}) failed: {}",
                    io::Error::last_os_error()
                )));
            }
            buf.truncate(requested);
            Ok(buf)
        }

        fn sleep(&mut self, duration: Duration) {
            thread::sleep(duration);
        }
    }

    fn enumerate_hid_interface_paths() -> Result<Vec<Vec<u16>>, TransportError> {
        let mut hid_guid = GUID {
            data1: 0,
            data2: 0,
            data3: 0,
            data4: [0; 8],
        };
        // SAFETY: `hid_guid` is a valid writable `GUID`.
        unsafe {
            HidD_GetHidGuid(&mut hid_guid);
        }

        let mut buf = Vec::<u16>::new();
        loop {
            let mut len: u32 = 0;
            // SAFETY: querying required buffer size for present HID interfaces.
            let cr = unsafe {
                CM_Get_Device_Interface_List_SizeW(
                    &mut len,
                    &hid_guid,
                    ptr::null(),
                    CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
                )
            };
            if cr != CR_SUCCESS {
                return Err(TransportError::HidError(format!(
                    "CM_Get_Device_Interface_List_SizeW failed with CONFIGRET {cr}"
                )));
            }
            if len <= 1 {
                return Ok(Vec::new());
            }

            buf.resize(len as usize, 0);
            // SAFETY: `buf` has capacity `len` UTF-16 code units.
            let cr = unsafe {
                CM_Get_Device_Interface_ListW(
                    &hid_guid,
                    ptr::null(),
                    buf.as_mut_ptr(),
                    len,
                    CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
                )
            };
            if cr == CR_SUCCESS {
                break;
            }
            if cr == CR_BUFFER_SMALL {
                continue;
            }
            return Err(TransportError::HidError(format!(
                "CM_Get_Device_Interface_ListW failed with CONFIGRET {cr}"
            )));
        }

        let mut paths = Vec::new();
        let mut rest = buf.as_slice();
        while let Some(nul_pos) = rest.iter().position(|&c| c == 0) {
            if nul_pos == 0 {
                break;
            }
            // Keep trailing NUL terminator for `CreateFileW`.
            paths.push(rest[..=nul_pos].to_vec());
            rest = &rest[nul_pos + 1..];
        }
        Ok(paths)
    }

    fn open_hid_handle(path_with_nul: &[u16], access: u32) -> Result<OwnedHandle, u32> {
        // SAFETY: `path_with_nul` is a valid NUL-terminated UTF-16 string.
        let handle = unsafe {
            CreateFileW(
                path_with_nul.as_ptr(),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null(),
                OPEN_EXISTING,
                0,
                ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            // SAFETY: `CreateFileW` just failed on this thread.
            Err(unsafe { GetLastError() })
        } else {
            // SAFETY: `handle` is a newly created valid handle owned exclusively by this wrapper.
            Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
        }
    }

    fn get_device_attributes(handle: HANDLE) -> Option<(u16, u16)> {
        // SAFETY: `HIDD_ATTRIBUTES` is a plain C struct where zero-initialization is valid.
        let mut attrs: HIDD_ATTRIBUTES = unsafe { mem::zeroed() };
        attrs.Size = mem::size_of::<HIDD_ATTRIBUTES>() as u32;
        // SAFETY: `handle` is open and `attrs.Size` is initialized.
        let ok = unsafe { HidD_GetAttributes(handle, &mut attrs) };
        if ok == 0 {
            None
        } else {
            Some((attrs.VendorID, attrs.ProductID))
        }
    }

    fn get_collection_caps(handle: HANDLE) -> Option<(u16, usize)> {
        // SAFETY: `PHIDP_PREPARSED_DATA` is an opaque pointer/handle where zero-initialization is valid.
        let mut preparsed: PHIDP_PREPARSED_DATA = unsafe { mem::zeroed() };
        // SAFETY: `handle` is open and `preparsed` receives an allocated opaque pointer on success.
        let ok = unsafe { HidD_GetPreparsedData(handle, &mut preparsed) };
        if ok == 0 {
            return None;
        }
        let guard = PreparsedDataGuard(preparsed);

        // SAFETY: `HIDP_CAPS` is a plain C struct where zero-initialization is valid.
        let mut caps: HIDP_CAPS = unsafe { mem::zeroed() };
        // SAFETY: `guard.0` is valid preparsed data for the lifetime of `guard`.
        let status = unsafe { HidP_GetCaps(guard.0, &mut caps) };
        if status == HIDP_STATUS_SUCCESS {
            Some((caps.UsagePage, usize::from(caps.FeatureReportByteLength)))
        } else {
            None
        }
    }
}

#[cfg(target_os = "windows")]
pub use windows_hid::WindowsHidTransport;

// ============================================================================
// Mock Transport for Unit Testing
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordedOperation {
    SetIdle,
    SetReport {
        w_value: u16,
        payload: [u8; REPORT_LEN],
    },
    GetReport {
        w_value: u16,
        length: u16,
    },
    Sleep(Duration),
}

#[derive(Debug, Default)]
pub struct MockTransport {
    pub operations: Vec<RecordedOperation>,
    pub canned_get_responses: VecDeque<Vec<u8>>,
    pub fail_next_transfer: Option<String>,
}

impl MockTransport {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns only the recorded `SET_REPORT` payloads and their `wValue` targets.
    pub fn set_reports(&self) -> Vec<(u16, [u8; REPORT_LEN])> {
        self.operations
            .iter()
            .filter_map(|op| match op {
                RecordedOperation::SetReport { w_value, payload } => Some((*w_value, *payload)),
                _ => None,
            })
            .collect()
    }
}

impl HidControlTransport for MockTransport {
    fn set_idle(&mut self) -> Result<(), TransportError> {
        if let Some(err) = self.fail_next_transfer.take() {
            return Err(TransportError::Mock(err));
        }
        self.operations.push(RecordedOperation::SetIdle);
        Ok(())
    }

    fn set_report(
        &mut self,
        w_value: u16,
        payload: &[u8; REPORT_LEN],
    ) -> Result<(), TransportError> {
        if let Some(err) = self.fail_next_transfer.take() {
            return Err(TransportError::Mock(err));
        }
        self.operations.push(RecordedOperation::SetReport {
            w_value,
            payload: *payload,
        });
        Ok(())
    }

    fn get_report(&mut self, w_value: u16, length: u16) -> Result<Vec<u8>, TransportError> {
        if let Some(err) = self.fail_next_transfer.take() {
            return Err(TransportError::Mock(err));
        }
        self.operations
            .push(RecordedOperation::GetReport { w_value, length });

        if let Some(resp) = self.canned_get_responses.pop_front() {
            let expected = usize::from(length);
            if resp.len() != expected {
                return Err(TransportError::ReadbackLengthMismatch {
                    expected,
                    actual: resp.len(),
                });
            }
            Ok(resp)
        } else {
            Ok(vec![0u8; usize::from(length)])
        }
    }

    fn sleep(&mut self, duration: Duration) {
        self.operations.push(RecordedOperation::Sleep(duration));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hid::protocol::{MUSIC_READBACK_LEN, WVALUE_REPORT_ID_1, WVALUE_REPORT_ID_2};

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
