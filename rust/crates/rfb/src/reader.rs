//! Bytes that arrived and are not used yet.

/// A queue of bytes that gives nothing until all of what is asked for is there.
#[derive(Default)]
pub(crate) struct Reader {
    bytes: Vec<u8>,
    used: usize,
}

impl Reader {
    pub fn push(&mut self, bytes: &[u8]) {
        if self.used > 0 {
            self.bytes.drain(..self.used);
            self.used = 0;
        }
        self.bytes.extend_from_slice(bytes);
    }

    /// Everything that is waiting.
    pub fn waiting(&self) -> &[u8] {
        &self.bytes[self.used..]
    }

    /// The next `count` bytes, which stay in the queue.
    pub fn peek(&self, count: usize) -> Option<&[u8]> {
        self.waiting().get(..count)
    }

    pub fn take(&mut self, count: usize) -> Option<&[u8]> {
        let start = self.used;
        let taken = self.bytes.get(start..start.checked_add(count)?)?;
        self.used += count;
        Some(taken)
    }

    /// Drops up to `count` bytes and says how many.
    pub fn skip(&mut self, count: usize) -> usize {
        let skipped = count.min(self.waiting().len());
        self.used += skipped;
        skipped
    }
}

pub(crate) fn be16(bytes: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([bytes[at], bytes[at + 1]])
}

pub(crate) fn be32(bytes: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}
