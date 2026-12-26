//! What a plugin that is not compiled in writes for the log of the server.

use crate::plugins::protocol::Secrets;

/// How many bytes of the end of it go to the log.
const LIMIT: usize = 4 * 1024;

/// The end of what a plugin wrote during one check. Dropped, also when the time of the check is over, it goes to the log.
pub struct LastWords {
    id: String,
    secrets: Secrets,
    kept: Vec<u8>,
    /// Whether something before it was dropped.
    is_cut: bool,
}

impl LastWords {
    /// None yet, of the plugin `id`, which was given `secrets`.
    pub fn new(id: &str, secrets: Secrets) -> Self {
        Self {
            id: id.into(),
            secrets,
            kept: Vec::new(),
            is_cut: false,
        }
    }

    pub fn keep(&mut self, bytes: &[u8]) {
        // However much it is, no more is copied than can stay.
        let end = &bytes[bytes.len().saturating_sub(LIMIT)..];
        self.is_cut |= end.len() < bytes.len();
        self.kept.extend_from_slice(end);
        if let Some(more) = self.kept.len().checked_sub(LIMIT).filter(|more| *more > 0) {
            self.kept.drain(..more);
            self.is_cut = true;
        }
    }

    /// What is told of it. The first line of what was cut may begin within a secret, which would not be found then.
    fn told(&self) -> String {
        let text = String::from_utf8_lossy(&self.kept);
        let whole = match (self.is_cut, text.split_once('\n')) {
            (false, _) => &*text,
            (true, Some((_, whole))) => whole,
            (true, None) => "",
        };
        self.secrets.taken_out(whole.trim_end())
    }
}

impl Drop for LastWords {
    fn drop(&mut self) {
        let told = self.told();
        if !told.is_empty() {
            // As `Debug` writes it, in one line: a plugin is not to write lines of the log.
            tracing::warn!("the plugin “{}” wrote: {told:?}", self.id);
        } else if self.is_cut {
            tracing::warn!(
                "the plugin “{}” wrote a line of more than {LIMIT} bytes, which is left out",
                self.id
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::protocol::Described;
    use crate::plugins::settings::Settings;

    #[test]
    fn the_end_is_kept_without_half_a_secret() {
        let described = Described::read(
            "a",
            br#"{"protocol":1,"name":"A","settings":[{"id":"key","type":"secret","label":"Key"}]}"#,
        );
        let secrets = described.unwrap().secrets(&Settings::default().with("key", "hunter2"));
        let told = |text: String| {
            let told = |size| {
                let mut words = LastWords::new("a", secrets.clone());
                for bytes in text.as_bytes().chunks(size) {
                    words.keep(bytes);
                }
                assert!(words.kept.len() <= LIMIT);
                words.told()
            };
            assert_eq!(told(1000), told(usize::MAX));
            told(1000)
        };
        assert_eq!(told("the key hunter2\n".into()), "the key …");
        let rest = "x".repeat(LIMIT - 8);
        // The cut falls within the first secret.
        assert_eq!(told(format!("hunter2\nab{rest}")), format!("ab{rest}"));
        assert_eq!(told(format!("hunter2 {rest}ab\nend")), "end");
        assert_eq!(told("hunter2".repeat(1000)), "");
    }
}
