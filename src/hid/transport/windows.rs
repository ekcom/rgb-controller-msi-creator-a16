//! Native Windows HID (`HidUsb` / `hid.dll`) transport and feature-report validation.
//!
//! # Why `unsafe` is used here
//! Rust's standard library has no safe Win32 HID API. Talking to Windows' built-in
//! `HidUsb` driver (without replacing the driver) requires calling C Win32 functions
//! (`hid.dll`, `cfgmgr32.dll`, `kernel32.dll`) through `windows-sys`, and every foreign
//! C call in Rust is `unsafe`. Using `windows-sys` directly avoids adding a C-based
//! wrapper dependency (such as `hidapi`) and keeps all `unsafe` code isolated to this
//! module behind RAII guards (`OwnedHandle`, `PreparsedDataGuard`) and `// SAFETY:`
//! comments.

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

    use super::{validate_feature_get_length, validate_feature_report_w_value};
    use crate::hid::protocol::{PRODUCT_ID, REPORT_LEN, VENDOR_ID};
    use crate::hid::transport::{HidControlTransport, TransportError};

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
            if !ok {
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
            if !ok {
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
        if !ok {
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
        if !ok {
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
