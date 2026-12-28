use crate::{Error, Result};

/// The discriminant is the setup token's wire tag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum RingProtocol {
    Credit = 5,
    Read = 8,
}

impl RingProtocol {
    pub const fn ready_word(self) -> usize {
        match self {
            Self::Credit => 1, // Reserved word, then READY.
            Self::Read => ReadFeedback::WORDS,
        }
    }

    pub const fn ready_offset(self) -> usize {
        self.ready_word() * size_of::<u32>()
    }

    pub const fn control_words(self) -> usize {
        self.ready_word() + 1
    }

    pub const fn control_size(self) -> usize {
        self.control_words() * size_of::<u32>()
    }

    pub fn decode_marker(self, bytes: &[u8]) -> Result<RingMarker> {
        match bytes {
            [byte] if *byte == RingMarker::Fin as u8 => Ok(RingMarker::Fin),
            [byte] if self == Self::Credit && *byte == RingMarker::Drained as u8 => {
                Ok(RingMarker::Drained)
            }
            _ => Err(Error::ConnectionFault(
                "invalid or out-of-order ring marker",
            )),
        }
    }
}

#[derive(Clone, Copy)]
#[repr(u8)]
pub enum RingMarker {
    Fin = 1,
    Drained = 2,
}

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
