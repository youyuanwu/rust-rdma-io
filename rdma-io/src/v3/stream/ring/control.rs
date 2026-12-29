use crate::{Error, Result};

pub const FIN: u8 = 1;
pub const READY_WORD: usize = ReadFeedback::WORDS;
pub const CONTROL_WORDS: usize = READY_WORD + 1;
pub const READY: u32 = u32::MAX;

/// The two native-endian words may reflect different publication times.
pub struct ReadFeedback {
    pub head: u32,
    pub reposted: u32,
}

impl ReadFeedback {
    pub const HEAD_WORD: usize = 0;
    pub const REPOST_WORD: usize = 1;
    const WORDS: usize = 2;
    pub const SIZE: usize = Self::WORDS * size_of::<u32>();

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        if bytes.len() != Self::SIZE {
            return Err(Error::ConnectionFault("invalid ring feedback length"));
        }
        let (words, _) = bytes.as_chunks::<4>();
        Ok(Self {
            head: u32::from_ne_bytes(words[Self::HEAD_WORD]),
            reposted: u32::from_ne_bytes(words[Self::REPOST_WORD]),
        })
    }
}
