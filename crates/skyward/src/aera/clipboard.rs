//! Shared RAM-only UTF-8 clipboard and chunked Host API 2 transfer state machine.
//! Matches `AERA-Recovery/android_bootable_recovery/aeraui/features/plugin_api/clipboard.hpp`.

use super::protocol::{
    self, CLIPBOARD_COMPLETE, CLIPBOARD_CONTINUE, CLIPBOARD_ERROR, CLIPBOARD_MORE, CLIPBOARD_READY,
    KIND_CLIPBOARD_CHUNK, KIND_CLIPBOARD_RESULT, KIND_GET_CLIPBOARD, KIND_SET_CLIPBOARD,
    MAX_CLIPBOARD_BYTES, PACKET_SIZE, RawPacket, TEXT_BYTES,
};

const CHUNK_CAPACITY: usize = TEXT_BYTES - 1;

#[derive(Default)]
pub struct SharedClipboard {
    text: String,
}

impl SharedClipboard {
    pub fn get(&self) -> &str {
        &self.text
    }

    pub fn set(&mut self, text: String) {
        if text.len() <= MAX_CLIPBOARD_BYTES && !text.contains('\0') {
            self.text = text;
        }
    }
}

#[derive(Default)]
pub struct ClipboardTransfer {
    read_id: u32,
    read_offset: usize,
    snapshot: Vec<u8>,
    write_id: u32,
    expected: usize,
    pending: Vec<u8>,
}

impl ClipboardTransfer {
    pub fn reset(&mut self) {
        self.read_id = 0;
        self.read_offset = 0;
        self.snapshot.clear();
        self.write_id = 0;
        self.expected = 0;
        self.pending.clear();
    }

    fn fail(&mut self, request_id: u32, reason: &str) -> [u8; PACKET_SIZE] {
        self.reset();
        protocol::encode_host(
            KIND_CLIPBOARD_RESULT,
            request_id,
            0,
            CLIPBOARD_ERROR,
            reason,
            "",
        )
    }

    pub fn handle(
        &mut self,
        request: &RawPacket,
        allowed: bool,
        clipboard: &mut SharedClipboard,
    ) -> [u8; PACKET_SIZE] {
        let id = request.request_id;
        if !allowed {
            return self.fail(id, "Clipboard is available only to the active plugin view.");
        }
        if id == 0 || !request.title.is_empty() {
            return self.fail(id, "Invalid clipboard request.");
        }

        match request.kind {
            KIND_GET_CLIPBOARD => {
                if !request.text.is_empty()
                    || (request.flags != 0 && request.flags != CLIPBOARD_CONTINUE)
                {
                    return self.fail(id, "Invalid clipboard read.");
                }
                if request.flags == 0 {
                    if request.value != 0 {
                        return self.fail(id, "Clipboard reads must start at offset zero.");
                    }
                    self.reset();
                    let text = clipboard.get();
                    if text.len() > MAX_CLIPBOARD_BYTES || text.contains('\0') {
                        return self.fail(id, "Clipboard text exceeds the limit or is not valid UTF-8.");
                    }
                    self.snapshot = text.as_bytes().to_vec();
                    self.read_id = id;
                } else if self.read_id != id
                    || request.value as usize != self.read_offset
                {
                    return self.fail(id, "Clipboard read offset or request ID changed.");
                }
                let offset = request.value as usize;
                let total = self.snapshot.len();
                let count = (total - offset).min(CHUNK_CAPACITY);
                let chunk = &self.snapshot[offset..offset + count];
                self.read_offset = offset + count;
                let flag = if self.read_offset < total {
                    CLIPBOARD_MORE
                } else {
                    CLIPBOARD_COMPLETE
                };
                let reply = protocol::encode_host_bytes(
                    KIND_CLIPBOARD_RESULT,
                    id,
                    total as u32,
                    flag,
                    b"",
                    chunk,
                );
                if flag == CLIPBOARD_COMPLETE {
                    self.reset();
                }
                reply
            }
            KIND_SET_CLIPBOARD => {
                if request.flags != 0
                    || !request.text.is_empty()
                    || request.value as usize > MAX_CLIPBOARD_BYTES
                {
                    return self.fail(id, "Invalid clipboard size or write request.");
                }
                self.reset();
                self.expected = request.value as usize;
                self.write_id = id;
                if self.expected == 0 {
                    clipboard.set(String::new());
                    self.reset();
                    return protocol::encode_host(
                        KIND_CLIPBOARD_RESULT,
                        id,
                        0,
                        CLIPBOARD_COMPLETE,
                        "",
                        "",
                    );
                }
                self.pending.reserve(self.expected);
                protocol::encode_host(
                    KIND_CLIPBOARD_RESULT,
                    id,
                    0,
                    CLIPBOARD_READY,
                    "",
                    "",
                )
            }
            KIND_CLIPBOARD_CHUNK => {
                if request.flags != 0
                    || self.write_id == 0
                    || id != self.write_id
                    || request.value as usize != self.pending.len()
                {
                    return self.fail(id, "Clipboard write offset or request ID changed.");
                }
                let count = request.text.len();
                if count == 0 || count > self.expected - self.pending.len() {
                    return self.fail(id, "Clipboard chunk exceeds the declared size.");
                }
                self.pending.extend_from_slice(&request.text);
                let staged = self.pending.len() as u32;
                if self.pending.len() < self.expected {
                    return protocol::encode_host(
                        KIND_CLIPBOARD_RESULT,
                        id,
                        staged,
                        CLIPBOARD_READY,
                        "",
                        "",
                    );
                }
                let Ok(valid) = String::from_utf8(std::mem::take(&mut self.pending)) else {
                    return self.fail(id, "Clipboard text is not valid UTF-8.");
                };
                if valid.contains('\0') {
                    return self.fail(id, "Clipboard text is not valid UTF-8.");
                }
                clipboard.set(valid);
                self.reset();
                protocol::encode_host(
                    KIND_CLIPBOARD_RESULT,
                    id,
                    staged,
                    CLIPBOARD_COMPLETE,
                    "",
                    "",
                )
            }
            _ => self.fail(id, "Invalid clipboard request."),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(kind: u32, id: u32, value: u32, flags: u32, text: &[u8]) -> RawPacket {
        RawPacket {
            kind,
            request_id: id,
            value,
            flags,
            title: Vec::new(),
            text: text.to_vec(),
        }
    }

    #[test]
    fn chunked_utf8_round_trip_splits_multibyte_boundaries_cleanly() {
        let mut store = SharedClipboard::default();
        let mut xfer = ClipboardTransfer::default();
        let sample = "中文测试😀".repeat(200); // > 1023 bytes
        assert!(sample.len() > CHUNK_CAPACITY);

        // Start write.
        let r = xfer.handle(&req(KIND_SET_CLIPBOARD, 11, sample.len() as u32, 0, b""), true, &mut store);
        assert_eq!(protocol::words(&r)[5], CLIPBOARD_READY);

        let bytes = sample.as_bytes();
        let mut offset = 0;
        while offset < bytes.len() {
            let end = (offset + CHUNK_CAPACITY).min(bytes.len());
            let r = xfer.handle(
                &req(KIND_CLIPBOARD_CHUNK, 11, offset as u32, 0, &bytes[offset..end]),
                true,
                &mut store,
            );
            offset = end;
            let expected_flag = if offset < bytes.len() { CLIPBOARD_READY } else { CLIPBOARD_COMPLETE };
            assert_eq!(protocol::words(&r)[5], expected_flag);
            assert_eq!(protocol::words(&r)[4], offset as u32);
        }
        assert_eq!(store.get(), sample);

        // Snapshot read across chunks even if clipboard mutates mid-transfer.
        let mut assembled = Vec::new();
        let mut read_off = 0_u32;
        let mut flags = 0_u32;
        loop {
            let r = xfer.handle(&req(KIND_GET_CLIPBOARD, 22, read_off, flags, b""), true, &mut store);
            if read_off == 0 {
                store.set("mutated".into());
            }
            let end = r[120..].iter().position(|&b| b == 0).unwrap();
            assembled.extend_from_slice(&r[120..120 + end]);
            read_off = assembled.len() as u32;
            let reply_flags = protocol::words(&r)[5];
            if reply_flags == CLIPBOARD_COMPLETE {
                break;
            }
            assert_eq!(reply_flags, CLIPBOARD_MORE);
            flags = CLIPBOARD_CONTINUE;
        }
        assert_eq!(String::from_utf8(assembled).unwrap(), sample);
    }

    #[test]
    fn rejects_invalid_utf8_and_background_access_without_clobbering() {
        let mut store = SharedClipboard::default();
        store.set("keep".into());
        let mut xfer = ClipboardTransfer::default();
        let r = xfer.handle(&req(KIND_GET_CLIPBOARD, 1, 0, 0, b""), false, &mut store);
        assert_eq!(protocol::words(&r)[5], CLIPBOARD_ERROR);

        let r = xfer.handle(&req(KIND_SET_CLIPBOARD, 2, 2, 0, b""), true, &mut store);
        assert_eq!(protocol::words(&r)[5], CLIPBOARD_READY);
        let r = xfer.handle(&req(KIND_CLIPBOARD_CHUNK, 2, 0, 0, &[0xff, 0xfe]), true, &mut store);
        assert_eq!(protocol::words(&r)[5], CLIPBOARD_ERROR);
        assert_eq!(store.get(), "keep");
    }
}
