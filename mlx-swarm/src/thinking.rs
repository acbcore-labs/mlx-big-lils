//! Deterministic stripper for reasoning/thinking blocks emitted by modern
//! local reasoning models (Gemma 4 `<|channel>thought...<channel|>`,
//! Qwen3.5 / Mellum2.1 `<think>...</think>`, `<thought>...</thought>`).
//! Preserves the reasoning trace separately for blackboard telemetry.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitOutput {
    pub reasoning: String,
    pub content: String,
}

const TAG_PAIRS: &[(&str, &str)] = &[
    ("<|channel>thought", "<channel|>"),
    ("<|thought|>", "<|/thought|>"),
    ("<think>", "</think>"),
    ("<thought>", "</thought>"),
];

pub fn split_thinking(raw: &str) -> SplitOutput {
    let mut reasoning_parts: Vec<String> = Vec::new();
    let mut clean = String::with_capacity(raw.len());
    let mut cursor = 0usize;

    while cursor < raw.len() {
        let rest = &raw[cursor..];
        let mut earliest: Option<(usize, &str, &str)> = None;

        for &(open, close) in TAG_PAIRS {
            if let Some(pos) = rest.find(open) {
                match earliest {
                    None => earliest = Some((pos, open, close)),
                    Some((best_pos, _, _)) if pos < best_pos => {
                        earliest = Some((pos, open, close));
                    }
                    _ => {}
                }
            }
        }

        match earliest {
            None => {
                clean.push_str(rest);
                break;
            }
            Some((rel_pos, open, close)) => {
                clean.push_str(&rest[..rel_pos]);
                let after_open = cursor + rel_pos + open.len();
                let tail = &raw[after_open..];
                if let Some(end_rel) = tail.find(close) {
                    let thought = tail[..end_rel].trim();
                    if !thought.is_empty() {
                        reasoning_parts.push(thought.to_string());
                    }
                    cursor = after_open + end_rel + close.len();
                } else {
                    // Unclosed thinking block (e.g., hit max_tokens mid-thought)
                    let thought = tail.trim();
                    if !thought.is_empty() {
                        reasoning_parts.push(thought.to_string());
                    }
                    break;
                }
            }
        }
    }

    SplitOutput {
        reasoning: reasoning_parts.join("\n---\n"),
        content: clean.trim().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_gemma4_channel_thought() {
        let raw = "<|channel>thought\nLet's analyze the bug.\n<channel|>{\"ok\": true}";
        let split = split_thinking(raw);
        assert_eq!(split.reasoning, "Let's analyze the bug.");
        assert_eq!(split.content, "{\"ok\": true}");
    }

    #[test]
    fn strips_qwen_think_tags() {
        let raw = "<think>\nStep 1\n</think>\n<<<FILE: src/lib.rs\n<<<SEARCH\na\n===\nb\n>>>REPLACE";
        let split = split_thinking(raw);
        assert_eq!(split.reasoning, "Step 1");
        assert!(split.content.starts_with("<<<FILE: src/lib.rs"));
    }

    #[test]
    fn handles_unclosed_thought_gracefully() {
        let raw = "<think>ran out of tokens while thinking...";
        let split = split_thinking(raw);
        assert_eq!(split.reasoning, "ran out of tokens while thinking...");
        assert_eq!(split.content, "");
    }
}
