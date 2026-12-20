/// Extracts unique `@mention` handles from message text in order of appearance.
///
/// Handles are normalized to lowercase. Email addresses (e.g. `a@b.com`) are ignored.
pub fn extract_mentions(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == b'@' {
            // Require start of text or non-identifier/non-email boundary before '@'.
            let valid_prefix = if i == 0 {
                true
            } else {
                let prev = bytes[i - 1];
                !(prev.is_ascii_alphanumeric() || matches!(prev, b'_' | b'-' | b'.' | b'@'))
            };

            if valid_prefix && i + 1 < bytes.len() && bytes[i + 1].is_ascii_alphanumeric() {
                let start = i + 1;
                let mut end = start + 1;
                while end < bytes.len()
                    && (bytes[end].is_ascii_alphanumeric()
                        || matches!(bytes[end], b'-' | b'_' | b'.'))
                {
                    end += 1;
                }
                // Trim trailing punctuation like '.' or '-' or '_'.
                while end > start && matches!(bytes[end - 1], b'.' | b'-' | b'_') {
                    end -= 1;
                }
                if end > start {
                    let handle = text[start..end].to_ascii_lowercase();
                    if !out.contains(&handle) {
                        out.push(handle);
                    }
                    i = end;
                    continue;
                }
            }
        }
        i += 1;
    }

    out
}

#[cfg(test)]
mod tests {
    use super::extract_mentions;

    #[test]
    fn extracts_basic_and_deduplicates() {
        assert_eq!(
            extract_mentions("hi @worker-1, please check @Planner and @worker-1."),
            vec!["worker-1", "planner"]
        );
    }

    #[test]
    fn ignores_emails_and_bare_at() {
        assert_eq!(extract_mentions("email alice@example.com or @ or @@foo"), Vec::<String>::new());
    }

    #[test]
    fn handles_punctuation_and_underscores() {
        assert_eq!(
            extract_mentions("(@agent_2): see @v1.2!"),
            vec!["agent_2", "v1.2"]
        );
    }
}
