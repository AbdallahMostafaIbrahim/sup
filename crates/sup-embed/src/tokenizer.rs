//! Reads the model's `tokenizer.json` and splits text into its tokens:
//! byte-fallback BPE over words that start with `▁`.
//!
//! The `tokenizers` crate reads the same file, but it held about 70 MB
//! after loading and 396 MB while loading. This keeps only the merge table
//! and single characters.
//!
//! Two differences are on purpose. Runs of spaces and line breaks count as
//! one space, and special tokens written in a message stay plain text.

use serde::{Deserialize, Deserializer, de};
use std::{
    borrow::Cow,
    collections::HashMap,
    hash::{BuildHasherDefault, Hasher},
};

const BOS: i32 = 2;
const EOS: i32 = 1;
/// Text past this many characters does not change the vector.
const MAX_CHARS: usize = 1024;
/// Tokens per text, with the two that mark its ends.
pub const MAX_TOKENS: usize = 256;

/// A fast hasher for the integer keys here. The keys come from the pinned
/// file, so nobody can pick colliding ones.
#[derive(Default)]
struct IntHasher(u64);

impl Hasher for IntHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        bytes.iter().for_each(|b| self.write_u64(u64::from(*b)));
    }
    fn write_u32(&mut self, n: u32) {
        self.write_u64(u64::from(n));
    }
    fn write_u64(&mut self, n: u64) {
        let x = (self.0 ^ n).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        self.0 = x ^ (x >> 32);
    }
}

type IntMap<K, V> = HashMap<K, V, BuildHasherDefault<IntHasher>>;

/// A string borrowed from the file when it has no escapes.
#[derive(PartialEq, Eq, Hash)]
struct Word<'a>(Cow<'a, str>);

impl<'de: 'a, 'a> Deserialize<'de> for Word<'a> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> de::Visitor<'de> for Visitor {
            type Value = Word<'de>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a string")
            }
            fn visit_borrowed_str<E: de::Error>(self, s: &'de str) -> Result<Self::Value, E> {
                Ok(Word(Cow::Borrowed(s)))
            }
            fn visit_str<E: de::Error>(self, s: &str) -> Result<Self::Value, E> {
                Ok(Word(Cow::Owned(s.into())))
            }
        }
        d.deserialize_str(Visitor)
    }
}

#[derive(Deserialize)]
struct File<'a> {
    #[serde(borrow)]
    model: Bpe<'a>,
}

#[derive(Deserialize)]
struct Bpe<'a> {
    #[serde(borrow)]
    vocab: HashMap<Word<'a>, u32>,
    #[serde(borrow)]
    merges: Vec<(Word<'a>, Word<'a>)>,
}

pub struct Tokenizer {
    chars: IntMap<u32, u32>,
    bytes: Vec<u32>,
    /// A pair of tokens to its rank and the token it becomes.
    merges: IntMap<u64, (u32, u32)>,
}

fn pair(a: u32, b: u32) -> u64 {
    u64::from(a) << 32 | u64::from(b)
}

impl Tokenizer {
    pub fn read(json: &str) -> Result<Self, String> {
        let file: File = serde_json::from_str(json).map_err(|e| e.to_string())?;
        let Bpe {
            vocab,
            merges: rules,
        } = file.model;
        let id = |s: &str| vocab.get(&Word(Cow::Borrowed(s))).copied();
        // The tab has no byte token, because it is a token itself.
        let bytes = (0..=255u8)
            .map(|b| {
                id(&format!("<0x{b:02X}>"))
                    .or_else(|| id(&char::from(b).to_string()).filter(|_| b.is_ascii()))
                    .ok_or("a byte token is missing")
            })
            .collect::<Result<_, _>>()?;
        if id("<eos>") != Some(EOS as u32) || id("<bos>") != Some(BOS as u32) {
            return Err("the special tokens moved".into());
        }
        let mut chars = IntMap::default();
        for (word, &token) in &vocab {
            let mut c = word.0.chars();
            if let (Some(only), None) = (c.next(), c.next()) {
                chars.insert(only as u32, token);
            }
        }
        let mut merges = IntMap::default();
        merges.reserve(rules.len());
        let mut joined = String::new();
        for (rank, (a, b)) in rules.iter().enumerate() {
            joined.clear();
            joined.push_str(&a.0);
            joined.push_str(&b.0);
            let (Some(a), Some(b), Some(both)) = (id(&a.0), id(&b.0), id(&joined)) else {
                return Err("a merge names an unknown token".into());
            };
            merges.insert(pair(a, b), (rank as u32, both));
        }
        Ok(Self {
            chars,
            bytes,
            merges,
        })
    }

    /// The tokens of `text`, with the marks for its start and end.
    pub fn encode(&self, text: &str) -> Vec<i32> {
        let mut out = vec![BOS];
        let cut = text
            .char_indices()
            .nth(MAX_CHARS)
            .map_or(text, |(i, _)| &text[..i]);
        for word in cut.split_whitespace() {
            self.word(word, &mut out);
            if out.len() >= MAX_TOKENS {
                out.truncate(MAX_TOKENS - 1);
                break;
            }
        }
        out.push(EOS);
        out
    }

    fn word(&self, word: &str, out: &mut Vec<i32>) {
        let mut parts: Vec<u32> = Vec::with_capacity(word.len() + 1);
        let mut buf = [0; 4];
        for c in std::iter::once('▁').chain(word.chars()) {
            match self.chars.get(&(c as u32)) {
                Some(&id) => parts.push(id),
                None => parts.extend(
                    c.encode_utf8(&mut buf)
                        .bytes()
                        .map(|b| self.bytes[usize::from(b)]),
                ),
            }
        }
        // Join the pair with the lowest rank, the first one on a tie, until
        // none is left.
        loop {
            let best = parts
                .windows(2)
                .enumerate()
                .filter_map(|(i, w)| self.merges.get(&pair(w[0], w[1])).map(|m| (m.0, i, m.1)))
                .min();
            let Some((_, at, joined)) = best else { break };
            parts[at] = joined;
            parts.remove(at + 1);
        }
        out.extend(parts.into_iter().map(|p| p as i32));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny() -> Tokenizer {
        let mut vocab = serde_json::Map::new();
        let mut words: Vec<String> = ["<pad>", "<eos>", "<bos>"].map(String::from).into();
        words.extend((0..=255).map(|b| format!("<0x{b:02X}>")));
        words.extend(["▁", "h", "i", "\"", "hi", "▁hi"].map(String::from));
        for (i, w) in words.iter().enumerate() {
            vocab.insert(w.clone(), i.into());
        }
        let json = serde_json::json!({
            "model": { "vocab": vocab, "merges": [["h", "i"], ["▁", "hi"]] }
        });
        Tokenizer::read(&json.to_string()).unwrap()
    }

    #[test]
    fn merges_by_rank_and_falls_back_to_bytes() {
        let t = tiny();
        let hi = 3 + 256 + 5;
        assert_eq!(t.encode("hi"), [BOS, hi, EOS]);
        assert_eq!(t.encode("  hi \n\t hi "), [BOS, hi, hi, EOS]);
        // "é" is not in the vocabulary: two bytes after the word mark.
        assert_eq!(t.encode("é"), [BOS, 3 + 256, 3 + 0xC3, 3 + 0xA9, EOS]);
        assert_eq!(t.encode(""), [BOS, EOS]);
    }

    #[test]
    fn long_text_is_cut_and_still_ends() {
        let t = tiny();
        let ids = t.encode(&"é ".repeat(5000));
        assert_eq!(ids.len(), MAX_TOKENS);
        assert_eq!(ids.last(), Some(&EOS));
    }

    #[test]
    fn a_wrong_file_is_an_error() {
        assert!(Tokenizer::read("{}").is_err());
        assert!(Tokenizer::read(r#"{"model":{"vocab":{},"merges":[]}}"#).is_err());
    }
}
