//! Cuts a recording into pieces the model takes in one go.

use std::ops::Range;

/// Samples a second, mono. What the model was trained on.
pub const RATE: u32 = 16_000;
/// The longest piece, in samples: 35 seconds, the model's own limit.
pub const PIECE: usize = 35 * RATE as usize;
/// A cut lies in the last five seconds of a piece.
const SEARCH: usize = 5 * RATE as usize;
/// A tenth of a second.
const WINDOW: usize = RATE as usize / 10;
/// The model refuses less than 20 ms, and nobody says a word in 100.
const SHORTEST: usize = WINDOW;
/// A recording whose loudest tenth of a second is under this has no speech.
/// About -66 dB, far under a whisper into a phone.
const SILENCE: f32 = 0.0005;

fn power(sound: &[f32]) -> f32 {
    sound.iter().map(|s| s * s).sum::<f32>() / sound.len().max(1) as f32
}

/// Nothing in it is loud enough to be speech. The model may invent words
/// for silence, so it never hears any.
pub fn silent(sound: &[f32]) -> bool {
    sound.len() < SHORTEST || sound.chunks(WINDOW).all(|w| power(w).sqrt() < SILENCE)
}

/// Pieces of at most [`PIECE`], in order and without gaps. Each cut is at
/// the quietest moment near the end of its piece, so it rarely splits a
/// word. The model was tested with the same rule.
pub fn pieces(sound: &[f32]) -> Vec<Range<usize>> {
    let (mut out, mut from) = (vec![], 0);
    while sound.len() - from > PIECE {
        let end = from + PIECE;
        let start = end - SEARCH;
        let quiet = sound[start..end]
            .as_chunks::<WINDOW>()
            .0
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| power(*a).total_cmp(&power(*b)))
            .map_or(end, |(i, _)| start + i * WINDOW + WINDOW / 2);
        out.push(from..quiet);
        from = quiet;
    }
    if from < sound.len() {
        out.push(from..sound.len());
    }
    out
}

/// Words a loop may have in one round.
const ROUND: usize = 8;
/// Rounds in a row that no speaker says, and how many of them stay.
const LOOP: usize = 6;
const KEEP: usize = 2;

/// The text on one line, and whether it was stuck. A model can write the
/// same few words until it runs out of room. Two rounds of them stay.
pub fn unloop(text: &str) -> (String, bool) {
    let words: Vec<&str> = text.split_whitespace().collect();
    let (mut out, mut at, mut stuck) = (vec![], 0, false);
    while at < words.len() {
        let found = (1..=ROUND).find_map(|n| {
            let round = words.get(at..at + n)?;
            let rounds = words[at..].chunks(n).take_while(|c| *c == round).count();
            (rounds >= LOOP).then_some((n, rounds))
        });
        if let Some((n, rounds)) = found {
            out.extend(&words[at..at + n * KEEP]);
            at += n * rounds;
            stuck = true;
            // The last round may have been cut short.
            if words.len() - at < n && words[at - n..].starts_with(&words[at..]) {
                break;
            }
        } else {
            out.push(words[at]);
            at += 1;
        }
    }
    (out.join(" "), stuck)
}
