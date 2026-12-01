//! Token estimation for providers that report no usage.
//!
//! A deliberately crude characters/4 heuristic. Estimates are always marked
//! [`UsageSource::Estimated`](crate::UsageSource::Estimated) and must never be
//! presented as billing data.

use crate::types::{ChatRequest, ChatResponse, ContentBlock, ImageSource, Usage};

/// Characters assumed per token.
const CHARS_PER_TOKEN: usize = 4;
/// Characters charged per image (about 1000 tokens).
const IMAGE_CHARS: usize = 4000;

fn block_chars(b: &ContentBlock) -> usize {
    match b {
        ContentBlock::Text { text } => text.chars().count(),
        ContentBlock::ToolCall {
            name, arguments, ..
        } => name.chars().count() + arguments.to_string().chars().count(),
        ContentBlock::ToolResult { content, .. } => content.chars().count(),
        ContentBlock::Image {
            source: ImageSource::Reference { .. } | ImageSource::Base64 { .. },
        } => IMAGE_CHARS,
        ContentBlock::Reasoning { text, .. } => text.chars().count(),
    }
}

/// Characters in the prompt side of a request.
#[must_use]
pub fn request_chars(req: &ChatRequest) -> usize {
    let mut n = req.system.as_ref().map_or(0, |s| s.chars().count());
    n += req
        .messages
        .iter()
        .flat_map(|m| &m.content)
        .map(block_chars)
        .sum::<usize>();
    n += req
        .tools
        .iter()
        .map(|t| t.name.len() + t.description.chars().count() + t.parameters.to_string().len())
        .sum::<usize>();
    n
}

/// Characters in a response's content.
#[must_use]
pub fn content_chars(content: &[ContentBlock]) -> usize {
    content.iter().map(block_chars).sum()
}

/// Converts a character count to estimated tokens (rounded up).
#[must_use]
pub fn chars_to_tokens(chars: usize) -> u64 {
    u64::try_from(chars.div_ceil(CHARS_PER_TOKEN)).unwrap_or(u64::MAX)
}

/// Estimates usage for a completed exchange.
#[must_use]
pub fn estimate_usage(req: &ChatRequest, resp: &ChatResponse) -> Usage {
    Usage::estimated(
        chars_to_tokens(request_chars(req)),
        chars_to_tokens(content_chars(&resp.content)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Message;
    use craft_domain::names::ModelId;

    #[test]
    fn rounds_up_and_marks_estimated() {
        let req = ChatRequest::new(ModelId::new("m").unwrap(), vec![Message::user("12345")]);
        let resp = ChatResponse {
            id: None,
            model: "m".into(),
            content: vec![ContentBlock::text("abcd")],
            finish_reason: crate::FinishReason::Stop,
            raw_finish_reason: None,
            usage: None,
            request_id: None,
            provider_metadata: Default::default(),
        };
        let u = estimate_usage(&req, &resp);
        assert_eq!((u.input_tokens, u.output_tokens, u.total_tokens), (2, 1, 3));
        assert_eq!(u.source, crate::UsageSource::Estimated);
    }
}
