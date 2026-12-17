//! A reply's streamed text as sentences to speak: split as it arrives, so the first sentence is
//! spoken while the rest is still being written, and read aloud the way a person would read it
//! (no Markdown, no code blocks, no table rows).
//!
//! Caramel-2's single takes go wrong most often on a very short line (its flaws are in the first
//! word or two), so a sentence of fewer than [`MIN_WORDS`] waits to go with the next.

/// Sentences shorter than this go with the next one.
const MIN_WORDS: usize = 4;

/// Splits streamed text into sentences ready to speak.
#[derive(Debug, Default)]
pub struct Splitter {
    /// Text not yet split off.
    pending: String,
    /// A cleaned sentence too short to speak alone, waiting for the next.
    short: String,
    /// Inside a fenced code block: its lines aren't spoken.
    fenced: bool,
}

impl Splitter {
    /// Takes the next piece of the text and returns the sentences it completed, cleaned.
    pub fn push(&mut self, delta: &str) -> Vec<String> {
        self.pending.push_str(delta);
        let mut out = Vec::new();
        while let Some(end) = boundary(&self.pending) {
            let piece: String = self.pending.drain(..end).collect();
            self.take(&piece, &mut out);
        }
        out
    }

    /// The rest, at the text's end.
    pub fn flush(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        let rest = std::mem::take(&mut self.pending);
        self.take(&rest, &mut out);
        let short = std::mem::take(&mut self.short);
        if !short.is_empty() {
            out.push(short);
        }
        self.fenced = false;
        out
    }

    fn take(&mut self, piece: &str, out: &mut Vec<String>) {
        for line in piece.split('\n') {
            if line.trim_start().starts_with("```") {
                self.fenced = !self.fenced;
                continue;
            }
            if self.fenced {
                continue;
            }
            let Some(text) = clean(line) else { continue };
            let joined = if self.short.is_empty() { text } else { format!("{} {text}", std::mem::take(&mut self.short)) };
            if joined.split_whitespace().count() < MIN_WORDS {
                self.short = joined;
            } else {
                out.push(joined);
            }
        }
    }
}

/// The byte index just past the first complete sentence or line in `s`, if there is one. A
/// sentence ends at `.`, `!` or `?` followed by a space and then a capital, a digit or a quote,
/// so "e.g. the" and "v1.2" don't end one; the character after the space has to have arrived.
fn boundary(s: &str) -> Option<usize> {
    for (i, c) in s.char_indices() {
        if c == '\n' {
            return Some(i + 1);
        }
        if matches!(c, '.' | '!' | '?') {
            // A numbered list's "1." starts its line rather than ending a sentence.
            let line = &s[s[..i].rfind('\n').map_or(0, |n| n + 1)..i];
            if c == '.' && !line.trim().is_empty() && line.trim().chars().all(|c| c.is_ascii_digit()) {
                continue;
            }
            let rest = &s[i + 1..];
            let after_space = rest.trim_start_matches([' ', '\t']);
            if after_space.len() == rest.len() {
                continue;
            }
            match after_space.chars().next() {
                Some(n) if n.is_uppercase() || n.is_ascii_digit() || matches!(n, '"' | '\'' | '“' | '(' | '*' | '`') => {
                    return Some(i + 1 + (rest.len() - after_space.len()));
                }
                Some('\n') => return Some(i + 1),
                _ => {}
            }
        }
    }
    None
}

/// One line or sentence as it should be read aloud, or None when nothing in it is worth saying:
/// Markdown marks go, links read as their text, a bare URL as "a link", fillers and ellipses as
/// `tts_caramel.py`'s `fluent()` drops them, and a table row, a rule or the master's `NO_REPLY`
/// says nothing.
pub fn clean(line: &str) -> Option<String> {
    let t = line.trim();
    if t.is_empty() || t.starts_with('|') || t.chars().all(|c| matches!(c, '-' | '*' | '_' | '=' | ' ')) {
        return None;
    }
    if t.trim_matches(|c: char| c == '`' || c == '.' || c == '*') == crate::master::quiet::MARKER {
        return None;
    }
    // Headings, quotes and list marks at the start.
    let mut t = t.trim_start_matches(['#', '>']).trim_start();
    if let Some(rest) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")).or_else(|| t.strip_prefix("+ ")) {
        t = rest;
    } else if let Some(dot) = t.find(". ").filter(|&d| d > 0 && d <= 3 && t[..d].chars().all(|c| c.is_ascii_digit())) {
        t = &t[dot + 2..];
    }
    let mut out = String::with_capacity(t.len());
    let mut rest = t;
    while let Some(c) = rest.chars().next() {
        // [text](url) reads as its text.
        if c == '['
            && let Some(close) = rest.find("](")
            && let Some(end) = rest[close..].find(')')
        {
            out.push_str(&rest[1..close]);
            rest = &rest[close + end + 1..];
            continue;
        }
        if rest.starts_with("http://") || rest.starts_with("https://") {
            out.push_str("a link");
            rest = rest.trim_start_matches(|c: char| !c.is_whitespace());
            continue;
        }
        if matches!(c, '*' | '`' | '_' | '~') && !(c == '_' && out.chars().last().is_some_and(char::is_alphanumeric)) {
            rest = &rest[c.len_utf8()..];
            continue;
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    let out = fluent(&out);
    out.chars().any(char::is_alphanumeric).then_some(out)
}

/// Drops fillers ("um", "uh", "er", "erm", "hmm") and turns an ellipsis into a comma: Caramel-2
/// performs them as hesitations.
fn fluent(text: &str) -> String {
    let text = text.replace("...", ", ").replace('…', ", ");
    let words: Vec<&str> = text
        .split_whitespace()
        .filter(|w| {
            let bare: String = w.chars().filter(|c| c.is_alphabetic()).collect::<String>().to_lowercase();
            !(matches!(bare.as_str(), "er" | "erm" | "hmm" | "hm") || (bare.chars().all(|c| c == 'u' || c == 'm' || c == 'h') && bare.starts_with('u') && bare.len() >= 2))
        })
        .collect();
    let joined = words.join(" ").replace(" ,", ",").replace(",,", ",");
    joined.trim_matches([',', ' ']).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(deltas: &[&str]) -> Vec<String> {
        let mut s = Splitter::default();
        let mut out: Vec<String> = deltas.iter().flat_map(|d| s.push(d)).collect();
        out.extend(s.flush());
        out
    }

    #[test]
    fn sentences_go_as_they_complete() {
        let mut s = Splitter::default();
        assert!(s.push("Your build finished and the").is_empty());
        assert!(s.push(" tests passed.").is_empty(), "the next character hasn't come");
        assert_eq!(s.push(" The review"), vec!["Your build finished and the tests passed."]);
        assert_eq!(s.flush(), vec!["The review"]);
    }

    #[test]
    fn abbreviations_and_versions_dont_split() {
        assert_eq!(all(&["Use v1.2 for that, e.g. the one on master. Then rerun it."]), vec!["Use v1.2 for that, e.g. the one on master.", "Then rerun it."]);
    }

    #[test]
    fn short_sentences_join_the_next() {
        assert_eq!(all(&["Done. I queued the fix into LUM-12's session."]), vec!["Done. I queued the fix into LUM-12's session."]);
        assert_eq!(all(&["Yes."]), vec!["Yes."], "a short reply still goes at the end");
    }

    #[test]
    fn markdown_reads_as_text() {
        assert_eq!(
            all(&["## Status\n- **LUM-12**: CI is `failing` on [the PR](https://github.com/x/y/pull/1).\n1. Rerun it at https://ci.example/run now.\n"]),
            vec!["Status LUM-12: CI is failing on the PR.", "Rerun it at a link now."]
        );
    }

    #[test]
    fn code_tables_and_quiet_say_nothing() {
        assert_eq!(all(&["Here's the change in that file today.\n```rust\nfn main() {}\n```\n| a | b |\n|---|---|\n"]), vec!["Here's the change in that file today."]);
        assert!(all(&["NO_REPLY"]).is_empty());
        assert!(all(&["`NO_REPLY`"]).is_empty());
    }

    #[test]
    fn fillers_and_ellipses_go() {
        assert_eq!(clean("So, um, the build... failed again today").as_deref(), Some("So, the build, failed again today"));
        assert_eq!(clean("snake_case stays").as_deref(), Some("snake_case stays"));
    }
}
