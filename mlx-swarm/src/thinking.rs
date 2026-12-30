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
    // Only consume consecutive leading blocks. A closer inside source cannot
    // close a truncated reasoning prefix. Never scan the payload for tags.
    let mut rest = raw.trim();
    let mut parts = Vec::new();
    while let Some(&(open, close)) = TAG_PAIRS.iter().find(|(open, _)| rest.starts_with(open)) {
        let tail = &rest[open.len()..];
        let boundary = [
            "```",
            "<<<FILE",
            "<<<NEW_FILE",
            "<<<SEARCH",
            "### FILE:",
            "=== FILE:",
        ]
        .iter()
        .filter_map(|marker| tail.find(marker))
        .min()
        .unwrap_or(tail.len());
        let (thought, next) = match tail[..boundary].split_once(close) {
            Some((thought, _)) => (thought, &tail[thought.len() + close.len()..]),
            None => (&tail[..boundary], &tail[boundary..]),
        };
        if !thought.trim().is_empty() {
            parts.push(thought.trim());
        }
        rest = next.trim_start();
    }
    SplitOutput {
        reasoning: parts.join("\n---\n"),
        content: rest.to_string(),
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
        let raw =
            "<think>\nStep 1\n</think>\n<<<FILE: src/lib.rs\n<<<SEARCH\na\n===\nb\n>>>REPLACE";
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

    #[test]
    fn reasoning_is_only_a_prefix() {
        for (open, close) in TAG_PAIRS {
            for language in ["python", "rust"] {
                let code =
                    format!("```{language}\nx = \"{open}literal{close}\"\ny = \"{open}\"\n```");
                assert_eq!(split_thinking(&code).content, code);
                for prefix in [format!("{open}plan{close}"), format!("{open}plan")] {
                    let parsed = split_thinking(&format!(" {prefix}\n{code}"));
                    assert_eq!(parsed.reasoning, "plan");
                    assert_eq!(parsed.content, code);
                }
            }
        }
        for marker in [
            "<<<FILE: a",
            "<<<NEW_FILE: a",
            "### FILE: a",
            "=== FILE: a",
            "<<<SEARCH",
        ] {
            let code = format!("{marker}\nprint('</think>','<think>')");
            assert_eq!(
                split_thinking(&format!("<think>partial\n{code}")).content,
                code
            );
        }
        let raw = r#"{"text":"<think>literal</think>"}"#;
        let parsed = split_thinking(&format!("<think>a</think> <thought>b</thought>{raw}"));
        assert_eq!(parsed.content, raw);
        assert_eq!(parsed.reasoning, "a\n---\nb");
    }
}
