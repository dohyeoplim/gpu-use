use crate::poller::JobState;

pub fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.peek() {
                Some('[') => {
                    chars.next();
                    for ch in chars.by_ref() {
                        if ('@'..='~').contains(&ch) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    while let Some(ch) = chars.next() {
                        if ch == '\x07' || (ch == '\x1b' && matches!(chars.peek(), Some('\\'))) {
                            if ch == '\x1b' {
                                chars.next();
                            }
                            break;
                        }
                    }
                }
                _ => {}
            }
            continue;
        }
        out.push(c);
    }
    out
}

pub fn extract_timestamp_key(fname: &str) -> String {
    let bytes = fname.as_bytes();
    if bytes.len() >= 15 {
        for i in 0..=bytes.len() - 15 {
            if bytes[i + 8] == b'-'
                && bytes[i..i + 8].iter().all(|b| b.is_ascii_digit())
                && bytes[i + 9..i + 15].iter().all(|b| b.is_ascii_digit())
            {
                return fname[i..i + 15].to_string();
            }
        }
    }
    "00000000-000000".to_string()
}

pub fn extract_compact_progress(text: &str) -> Option<String> {
    if let Some(pos) = text.find("%|") {
        let left = text[..pos].trim();
        let pct = left.split_whitespace().last().unwrap_or("");
        if pct.chars().all(|c| c.is_ascii_digit()) && !pct.is_empty() {
            return Some(format!("{pct}%"));
        }
    }
    let bytes = text.as_bytes();
    for i in 0..bytes.len() {
        if bytes[i] == b'[' {
            if let Some(rel_end) = text[i + 1..].find(']') {
                let inner = text[i + 1..i + 1 + rel_end].trim();
                let candidate = inner.strip_prefix("step ").unwrap_or(inner).trim();
                if let Some((a, b)) = candidate.split_once('/') {
                    let a = a.trim();
                    let b = b.trim();
                    if !a.is_empty()
                        && !b.is_empty()
                        && a.chars().all(|c| c.is_ascii_digit())
                        && b.chars().all(|c| c.is_ascii_digit())
                    {
                        return Some(format!("{a}/{b}"));
                    }
                }
            }
        }
    }
    None
}

pub fn extract_progress_pin(lines: &[String]) -> Option<String> {
    for l in lines.iter().rev().take(40) {
        let trimmed = l.trim();
        if trimmed.contains("%|") {
            let pct_part = trimmed.split("%|").next().unwrap_or("").trim();
            let pct = pct_part.split_whitespace().last().unwrap_or("");
            let right = trimmed.rsplit('|').next().unwrap_or("").trim();
            if !pct.is_empty() && pct.chars().all(|c| c.is_ascii_digit()) && !right.is_empty() {
                return Some(format!("{pct}% {right}"));
            }
        }
        if let Some(idx) = trimmed.find("[step ") {
            if let Some(end) = trimmed[idx..].find(']') {
                return Some(trimmed[idx + 1..idx + end].to_string());
            }
        }
    }
    None
}

pub fn detect_job_state(clean_summary: &str) -> JobState {
    let head: String = clean_summary.chars().take(16).collect();
    if head.contains("RUN") {
        JobState::Running
    } else if head.contains("ERR") || head.contains("FAIL") {
        JobState::Err
    } else if head.contains("OK") || head.contains("DONE") {
        JobState::Ok
    } else {
        JobState::Other
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_ansi_csi_osc() {
        assert_eq!(strip_ansi("\x1b[1;32mRUN\x1b[0m \x1b]0;title\x07ok"), "RUN ok");
    }

    #[test]
    fn parse_progress_tokens() {
        assert_eq!(
            extract_compact_progress("Eval:  72%|█████| 2256/3137 [13:09<03:32]"),
            Some("72%".to_string())
        );
        assert_eq!(
            extract_compact_progress("[3/6] RUN: python eval.py"),
            Some("3/6".to_string())
        );
        assert_eq!(
            extract_compact_progress("[step 250/500] loss=0.4"),
            Some("250/500".to_string())
        );
        assert_eq!(extract_compact_progress("한글 로그 테스트"), None);
    }

    #[test]
    fn parse_timestamp_key() {
        assert_eq!(
            extract_timestamp_key("iccv_suite_20261231-015635.log"),
            "20261231-015635"
        );
    }
}
