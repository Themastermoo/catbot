// SPDX-License-Identifier: Apache-2.0
//! Text to Piper's phoneme numbers (voice stage R3a).
//!
//! Piper was trained on espeak-ng's IPA. Catbot has no espeak, so each word comes from the
//! voice's word list (`lexicon-en-us.txt`, espeak's own pronunciations, the file sherpa-onnx
//! uses). A word that isn't in it (a name, a number, a new word) gets Kokoro's English rules,
//! turned from Misaki's symbols into espeak's IPA.
//!
//! Piper's numbers: `^` (start), then each phoneme followed by `_` (pad), then `$` (end), one
//! number per character, from the voice's `tokens.txt`.

use std::collections::HashMap;

/// Misaki's symbols as espeak writes them (Misaki's own README lists the pairs).
const FROM_MISAKI: &[(&str, &str)] = &[
    ("A", "eɪ"),
    ("I", "aɪ"),
    ("W", "aʊ"),
    ("Y", "ɔɪ"),
    ("O", "oʊ"),
    ("Q", "əʊ"),
    ("T", "ɾ"),
    ("ʤ", "dʒ"),
    ("ʧ", "tʃ"),
    ("ᵊ", "ə"),
    ("ɜɹ", "ɜː"),
    ("əɹ", "ɚ"),
    ("i", "iː"),
    ("u", "uː"),
    ("ɑ", "ɑː"),
    ("ɔ", "ɔː"),
];

pub struct Phonemes {
    ids: HashMap<char, u32>,
    words: HashMap<String, String>,
    pad: u32,
    start: u32,
    end: u32,
}

impl Phonemes {
    /// From the voice's `tokens.txt` ("symbol number" a line) and word list ("word || p h o n e s").
    pub fn load(tokens: &str, lexicon: &str) -> Result<Self, String> {
        let mut ids = HashMap::new();
        for line in tokens.lines() {
            // The symbol can be a space: the number is whatever follows the last space.
            let Some((symbol, number)) = line.rsplit_once(' ') else { continue };
            let mut chars = symbol.chars();
            if let (Some(c), None, Ok(n)) = (chars.next(), chars.next(), number.trim().parse::<u32>()) {
                ids.insert(c, n);
            }
        }
        let id = |c: char| ids.get(&c).copied().ok_or_else(|| format!("tokens.txt has no \"{c}\""));
        let (pad, start, end) = (id('_')?, id('^')?, id('$')?);
        id(' ')?;
        let mut words = HashMap::new();
        for line in lexicon.lines() {
            if line.starts_with('#') {
                continue;
            }
            let Some((word, phones)) = line.split_once(" || ") else { continue };
            if !word.contains(' ') {
                words.entry(word.to_string()).or_insert_with(|| phones.split_whitespace().collect::<String>());
            }
        }
        if words.is_empty() {
            return Err("the word list is empty".into());
        }
        Ok(Phonemes { ids, words, pad, start, end })
    }

    /// The text's sentences, each as Piper's numbers.
    pub fn sentences(&self, text: &str) -> Vec<Vec<u32>> {
        split_sentences(text).iter().map(|s| self.ids_of(&self.ipa(s))).filter(|ids| ids.len() > 3).collect()
    }

    fn ids_of(&self, ipa: &str) -> Vec<u32> {
        let mut out = vec![self.start, self.pad];
        for c in ipa.chars() {
            if let Some(id) = self.ids.get(&c) {
                out.push(*id);
                out.push(self.pad);
            }
        }
        out.push(self.end);
        out
    }

    /// One sentence in espeak's IPA, as Piper heard it in training: words apart, punctuation kept.
    pub fn ipa(&self, sentence: &str) -> String {
        let mut out = String::new();
        let mut word = String::new();
        let flush = |word: &mut String, out: &mut String| {
            if word.is_empty() {
                return;
            }
            if !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
            }
            out.push_str(&self.word(word));
            word.clear();
        };
        for c in sentence.chars() {
            let c = match c {
                '’' | '‘' => '\'',
                c => c,
            };
            if c.is_alphanumeric() || (c == '\'' && !word.is_empty()) {
                word.extend(c.to_lowercase());
            } else {
                flush(&mut word, &mut out);
                match c {
                    '!' | ',' | '.' | ':' | ';' | '?' => {
                        while out.ends_with(' ') {
                            out.pop();
                        }
                        if !out.is_empty() {
                            out.push(c);
                            out.push(' ');
                        }
                    }
                    _ => {
                        if !out.is_empty() && !out.ends_with(' ') {
                            out.push(' ');
                        }
                    }
                }
            }
        }
        flush(&mut word, &mut out);
        out.trim_end().to_string()
    }

    /// One word's pronunciation: the word list's, or Kokoro's rules in espeak's symbols.
    fn word(&self, word: &str) -> String {
        let word = word.trim_matches('\'');
        if let Some(found) = self.words.get(word) {
            return found.clone();
        }
        let misaki = crate::kokoro::english(word);
        let mut ipa = String::new();
        let chars: Vec<char> = misaki.chars().collect();
        let mut i = 0;
        'next: while i < chars.len() {
            for (from, to) in FROM_MISAKI {
                let n = from.chars().count();
                if chars.get(i..i + n).is_some_and(|s| s.iter().copied().eq(from.chars())) {
                    ipa.push_str(to);
                    i += n;
                    continue 'next;
                }
            }
            if chars[i] != ' ' && self.ids.contains_key(&chars[i]) {
                ipa.push(chars[i]);
            }
            i += 1;
        }
        ipa
    }
}

/// Sentences end at . ! or ? followed by a space or the end.
fn split_sentences(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut now = String::new();
    let chars: Vec<char> = text.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        now.push(*c);
        if matches!(c, '.' | '!' | '?') && chars.get(i + 1).is_none_or(|n| n.is_whitespace()) {
            if !now.trim().is_empty() {
                out.push(now.trim().to_string());
            }
            now.clear();
        }
    }
    if !now.trim().is_empty() {
        out.push(now.trim().to_string());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKENS: &str = "_ 0\n^ 1\n$ 2\n  3\n! 4\n, 8\n. 10\na 14\nd 17\nh 20\nl 24\nn 26\no 27\ns 31\nt 32\nw 35\nə 59\nɪ 74\nʊ 100\nˈ 120\nɹ 88\nð 41\nz 38\ne 18\nɚ 60\nɾ 92\nɔ 54\nː 122\ni 21\n";
    const LEXICON: &str = "# Lexicon\nhello || h ə lˈ o ʊ\nsound || sˈ a ʊ n d\nthis || ð ˈɪ s\nis || ɪ z\na cappella || ə k ə p ˈɛ l ə\n";

    #[test]
    fn words_come_from_the_list_with_punctuation_kept() {
        let p = Phonemes::load(TOKENS, LEXICON).unwrap();
        assert_eq!(p.ipa("Hello, this is sound!"), "həlˈoʊ, ðˈɪs ɪz sˈaʊnd!");
        assert_eq!(p.ipa("“Hello” — sound."), "həlˈoʊ sˈaʊnd.");
    }

    #[test]
    fn a_word_not_in_the_list_uses_kokoros_rules_in_espeaks_symbols() {
        let p = Phonemes::load(TOKENS, LEXICON).unwrap();
        // Misaki says "water" wˈɔɾəɹ; espeak writes wˈɔːɾɚ.
        assert_eq!(p.word("water"), "wˈɔːɾɚ");
    }

    #[test]
    fn numbers_are_one_per_character_with_pads_between() {
        let p = Phonemes::load(TOKENS, LEXICON).unwrap();
        let s = p.sentences("Hello. Is this sound?");
        assert_eq!(s.len(), 2);
        // ^ _ h _ ə _ l _ ˈ _ o _ ʊ _ . _ $
        assert_eq!(s[0], vec![1, 0, 20, 0, 59, 0, 24, 0, 120, 0, 27, 0, 100, 0, 10, 0, 2]);
        assert!(Phonemes::load("a 1\n", LEXICON).is_err(), "tokens.txt must have the pad, start and end");
    }

    #[test]
    fn sentences_split_at_their_ends_only() {
        assert_eq!(split_sentences("It costs 3.50 now. Yes! OK"), vec!["It costs 3.50 now.", "Yes!", "OK"]);
    }
}
