use std::fmt;

use rand::RngExt;
use sha2::{Digest, Sha256};

/// Digits and letters without the ones that look alike.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
/// In characters: 128 random bits, and 22 that tell a typo.
const LENGTH: usize = 30;
const GROUP: usize = 5;

/// The secret that computers have in common. It's random, so nobody can guess it, and
/// people carry it from one computer to the next.
#[derive(Clone, PartialEq, Eq)]
pub struct SyncCode([u8; 16]);

/// Why a code can't be right.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadCode {
    /// How many characters are there.
    Length(usize),
    Typo,
}

impl fmt::Display for BadCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Length(n) => write!(f, "A sync code has {LENGTH} characters, not {n}"),
            Self::Typo => f.write_str("There is a typo in this code"),
        }
    }
}

impl std::error::Error for BadCode {}

fn hash(purpose: &str, secret: &[u8]) -> [u8; 32] {
    let digest = Sha256::new()
        .chain_update("deepwork sync 1 ")
        .chain_update(purpose)
        .chain_update([0])
        .chain_update(secret);
    digest.finalize().into()
}

impl SyncCode {
    pub fn random() -> Self {
        Self(rand::rng().random())
    }

    /// Reads what someone typed, however they wrote it.
    pub fn parse(text: &str) -> Result<Self, BadCode> {
        let digit = |c: char| match c.to_ascii_uppercase() {
            'O' => Some(0),
            'I' | 'L' => Some(1),
            c => ALPHABET.iter().position(|a| char::from(*a) == c),
        };
        let chars: Vec<char> = text.chars().filter(|c| c.is_alphanumeric()).collect();
        if chars.len() != LENGTH {
            return Err(BadCode::Length(chars.len()));
        }
        // 150 bits, the first ones on top.
        let (mut high, mut low) = (0u128, 0u32);
        for (i, c) in chars.into_iter().enumerate() {
            let digit = digit(c).ok_or(BadCode::Typo)?;
            match i {
                0..25 => high = high << 5 | digit as u128,
                25 => {
                    high = high << 3 | (digit >> 2) as u128;
                    low = digit as u32 & 3;
                }
                _ => low = low << 5 | digit as u32,
            }
        }
        let code = Self(high.to_be_bytes());
        if code.check() == low {
            Ok(code)
        } else {
            Err(BadCode::Typo)
        }
    }

    /// 22 bits.
    fn check(&self) -> u32 {
        let [a, b, c, ..] = hash("check", &self.0);
        u32::from_be_bytes([0, a, b, c]) >> 2
    }

    pub(super) fn key(&self) -> [u8; 32] {
        hash("key", &self.0)
    }

    /// Tells the files of different codes apart, and nothing about the code.
    pub(super) fn mark(&self) -> [u8; 8] {
        let [a, b, c, d, e, f, g, h, ..] = hash("mark", &self.0);
        [a, b, c, d, e, f, g, h]
    }
}

impl fmt::Display for SyncCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (high, low) = (u128::from_be_bytes(self.0), self.check());
        for i in 0..LENGTH {
            let digit = match i {
                0..25 => (high >> (3 + 5 * (24 - i))) as usize,
                25 => (high as usize & 7) << 2 | (low >> 20) as usize,
                _ => (low >> (5 * (LENGTH - 1 - i))) as usize,
            };
            if i > 0 && i % GROUP == 0 {
                f.write_str("-")?;
            }
            write!(f, "{}", char::from(ALPHABET[digit % 32]))?;
        }
        Ok(())
    }
}

/// Doesn't end up in a log.
impl fmt::Debug for SyncCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SyncCode(…)")
    }
}
