//! LocalAgreement-2 stable-prefix tracker for zero-backspace live cursor typing.
//!
//! Compares consecutive streaming STT partials and commits only leading word
//! prefixes that have remained stable across two updates, holding back the
//! trailing unstabilized words until confirmed or finalized.

const SAFETY_LAG_WORDS: usize = 2;

/// Tracks committed word prefixes per dictation session/utterance.
#[derive(Debug, Default)]
pub struct LocalAgreementTracker {
    turn_id: u32,
    prev_words: Vec<String>,
    committed_len: usize,
    has_typed_in_turn: bool,
}

impl LocalAgreementTracker {
    /// Resets all state when a dictation session closes or starts fresh.
    pub fn reset_session(&mut self) {
        self.turn_id = 0;
        self.prev_words.clear();
        self.committed_len = 0;
        self.has_typed_in_turn = false;
    }

    /// Evaluates a new streaming partial and returns the newly stabilized
    /// prefix delta to type immediately, if any.
    pub fn next_delta(&mut self, turn_id: u32, partial: &str) -> Option<String> {
        if self.turn_id != turn_id {
            self.turn_id = turn_id;
            self.prev_words.clear();
            self.committed_len = 0;
            self.has_typed_in_turn = false;
        }

        let curr_words: Vec<String> = partial.split_whitespace().map(str::to_string).collect();
        let lcp = self
            .prev_words
            .iter()
            .zip(curr_words.iter())
            .take_while(|(a, b)| a == b)
            .count();

        let safe_commit = lcp.saturating_sub(SAFETY_LAG_WORDS);
        let delta = if safe_commit > self.committed_len {
            let slice = &curr_words[self.committed_len..safe_commit];
            let joined = slice.join(" ");
            let text = if self.has_typed_in_turn {
                format!(" {joined}")
            } else {
                joined
            };
            self.committed_len = safe_commit;
            self.has_typed_in_turn = true;
            Some(text)
        } else {
            None
        };

        self.prev_words = curr_words;
        delta
    }

    /// Consumes the remainder of a finalized utterance after any live-typed
    /// prefix, returning `(text_to_type, used_live_prefix)` and resetting
    /// per-utterance word state for the next utterance in the same session.
    pub fn finish_utterance(&mut self, turn_id: u32, final_text: &str) -> (String, bool) {
        if self.turn_id != turn_id || self.committed_len == 0 {
            self.prev_words.clear();
            self.committed_len = 0;
            return (final_text.to_string(), false);
        }

        let final_words: Vec<&str> = final_text.split_whitespace().collect();
        let remaining = if final_words.len() > self.committed_len {
            format!(" {}", final_words[self.committed_len..].join(" "))
        } else {
            String::new()
        };

        self.prev_words.clear();
        self.committed_len = 0;
        (remaining, true)
    }
}

#[cfg(test)]
mod tests {
    use super::LocalAgreementTracker;

    #[test]
    fn commits_stable_prefix_with_lag_and_flushes_tail() {
        let mut tracker = LocalAgreementTracker::default();
        assert_eq!(tracker.next_delta(1, "hello world how are"), None);
        assert_eq!(
            tracker.next_delta(1, "hello world how are you"),
            Some("hello world".to_string())
        );
        assert_eq!(
            tracker.next_delta(1, "hello world how are you doing today"),
            Some(" how".to_string())
        );
        let (tail, used_prefix) =
            tracker.finish_utterance(1, "Hello world how are you doing today.");
        assert!(used_prefix);
        assert_eq!(tail, " are you doing today.");
    }

    #[test]
    fn resets_between_turns() {
        let mut tracker = LocalAgreementTracker::default();
        tracker.next_delta(1, "one two three four");
        tracker.next_delta(1, "one two three four five");
        assert_eq!(tracker.next_delta(2, "alpha beta gamma delta"), None);
        let (tail, used_prefix) = tracker.finish_utterance(2, "alpha beta gamma delta");
        assert!(!used_prefix);
        assert_eq!(tail, "alpha beta gamma delta");
    }
}
