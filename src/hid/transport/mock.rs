use std::collections::VecDeque;
use std::time::Duration;

use super::{HidControlTransport, TransportError};
use crate::hid::protocol::REPORT_LEN;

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
