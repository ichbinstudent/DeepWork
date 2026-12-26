//! Splits texts into the pieces the model knows, like the `Unigram` tokenizer of
//! Hugging Face does: of all ways to split a word, the likeliest one is taken.

use std::collections::HashMap;

use serde::Deserialize;
use unicode_normalization::UnicodeNormalization;

use crate::Done;

/// What the model takes at most.
const MAX_TOKENS: usize = 256;
const START: i32 = 0;
const END: i32 = 2;
/// Every word starts with this instead of a space.
const WORD_START: char = '\u{2581}';
/// How much less likely an unknown character is than the rarest piece.
const UNKNOWN_PENALTY: f32 = 10.0;

#[derive(Deserialize)]
struct File {
    model: Unigram,
}

#[derive(Deserialize)]
struct Unigram {
    unk_id: i32,
    /// The pieces and the logarithms of how likely they are.
    vocab: Vec<(String, f32)>,
}

#[derive(Clone, Copy)]
struct Piece {
    id: i32,
    score: f32,
}

pub struct Tokenizer {
    pieces: HashMap<String, Piece>,
    longest: usize,
    unknown: Piece,
}

/// The likeliest way to the end of a part of a word.
#[derive(Clone, Copy)]
struct Path {
    score: f32,
    /// Where its last piece starts, and which one it is.
    from: usize,
    id: i32,
}

impl Tokenizer {
    /// Reads a `tokenizer.json`.
    pub fn parse(json: &[u8]) -> Done<Self> {
        let File { model } = serde_json::from_slice(json)?;
        let rarest = model.vocab.iter().map(|(_, score)| *score);
        let rarest = rarest.fold(0.0, f32::min);
        let longest = model.vocab.iter().map(|(piece, _)| piece.chars().count());
        let longest = longest.max().unwrap_or(0);
        let ids = 0..;
        let pieces = ids.zip(model.vocab);
        Ok(Self {
            pieces: pieces
                .map(|(id, (piece, score))| (piece, Piece { id, score }))
                .collect(),
            longest,
            unknown: Piece {
                id: model.unk_id,
                score: rarest - UNKNOWN_PENALTY,
            },
        })
    }

    pub fn encode(&self, text: &str) -> Vec<i32> {
        let text: String = text.nfkc().collect();
        let mut tokens = vec![START];
        for word in text.split_whitespace() {
            tokens.extend(self.split(word));
        }
        tokens.truncate(MAX_TOKENS - 1);
        tokens.push(END);
        tokens
    }

    fn split(&self, word: &str) -> Vec<i32> {
        let chars: Vec<char> = std::iter::once(WORD_START).chain(word.chars()).collect();
        let unreached = Path {
            score: f32::NEG_INFINITY,
            from: 0,
            id: self.unknown.id,
        };
        // The best path to each position.
        let mut paths = vec![unreached; chars.len() + 1];
        paths[0].score = 0.0;
        for from in 0..chars.len() {
            let mut text = String::new();
            for to in from + 1..=chars.len().min(from + self.longest.max(1)) {
                text.push(chars[to - 1]);
                let known = self.pieces.get(&text).copied();
                let Some(piece) = known.or((to == from + 1).then_some(self.unknown)) else {
                    continue;
                };
                let score = paths[from].score + piece.score;
                if score > paths[to].score {
                    let id = piece.id;
                    paths[to] = Path { score, from, id };
                }
            }
        }
        let mut ids = Vec::new();
        let mut at = chars.len();
        while at > 0 {
            ids.push(paths[at].id);
            at = paths[at].from;
        }
        ids.reverse();
        // Unknown characters in a row are one unknown piece.
        ids.dedup_by(|a, b| a == b && *a == self.unknown.id);
        ids
    }
}

#[cfg(test)]
mod tests;
