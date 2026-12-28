use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use rand::RngExt;

use super::SyncCode;

const MAGIC: &[u8; 8] = b"DWSYNC1\n";
const MARK: usize = 8;
const NONCE: usize = 24;
const HEAD: usize = MAGIC.len() + MARK + NONCE;

/// Why a file can't be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Unreadable {
    /// It belongs to computers with another code.
    OtherCode,
    /// It isn't one of ours, only half there, or changed by someone.
    Broken,
}

fn extra(head: &[u8], name: &str) -> Vec<u8> {
    [head, name.as_bytes()].concat()
}

/// Encrypts what a file with this name is going to have.
pub(super) fn seal(code: &SyncCode, name: &str, text: &[u8]) -> Vec<u8> {
    let nonce: [u8; NONCE] = rand::rng().random();
    let head = [&MAGIC[..], &code.mark(), &nonce].concat();
    let payload = Payload {
        msg: text,
        aad: &extra(&head, name),
    };
    let sealed = XChaCha20Poly1305::new(&code.key().into())
        .encrypt(&XNonce::from(nonce), payload)
        .expect("encrypting in memory works");
    [head, sealed].concat()
}

pub(super) fn open(code: &SyncCode, name: &str, file: &[u8]) -> Result<Vec<u8>, Unreadable> {
    let (head, sealed) = file.split_at_checked(HEAD).ok_or(Unreadable::Broken)?;
    let (magic, rest) = head.split_at(MAGIC.len());
    let (mark, nonce) = rest.split_at(MARK);
    if magic != MAGIC {
        return Err(Unreadable::Broken);
    }
    if mark != code.mark() {
        return Err(Unreadable::OtherCode);
    }
    let nonce = <[u8; NONCE]>::try_from(nonce).map_err(|_| Unreadable::Broken)?;
    let payload = Payload {
        msg: sealed,
        aad: &extra(head, name),
    };
    XChaCha20Poly1305::new(&code.key().into())
        .decrypt(&XNonce::from(nonce), payload)
        .map_err(|_| Unreadable::Broken)
}
