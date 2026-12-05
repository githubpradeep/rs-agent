//! Shared SSE byte-stream → line buffering for provider streaming APIs.
//!
//! Reqwest delivers TCP chunks that often split mid-`data: …` line. Parsing
//! each chunk with `.lines()` alone drops incomplete events and can yield empty
//! assistant turns (especially on DeepSeek and other OpenAI-compat providers).

use crate::ai::types::{ProviderError, StreamDelta};
use futures::StreamExt;
use std::collections::VecDeque;

/// Map a reqwest byte stream into parsed SSE deltas, preserving incomplete lines
/// across chunk boundaries.
pub(crate) fn sse_delta_stream<S, B, F, I>(
    byte_stream: S,
    parse_line: F,
) -> impl futures::Stream<Item = Result<StreamDelta, ProviderError>>
where
    S: futures::Stream<Item = Result<B, reqwest::Error>> + Unpin,
    B: AsRef<[u8]>,
    F: Fn(&str) -> I + Unpin,
    I: IntoIterator<Item = StreamDelta>,
{
    struct State<S, F> {
        stream: S,
        buf: Vec<u8>,
        consumed: usize,
        scanned: usize,
        ready: VecDeque<StreamDelta>,
        parse_line: F,
        done: bool,
    }

    futures::stream::unfold(
        State {
            stream: byte_stream,
            buf: Vec::new(),
            consumed: 0,
            scanned: 0,
            ready: VecDeque::new(),
            parse_line,
            done: false,
        },
        |mut state| async move {
            loop {
                if let Some(delta) = state.ready.pop_front() {
                    return Some((Ok(delta), state));
                }
                if state.done {
                    return None;
                }
                if let Some(relative) = state.buf[state.scanned..].iter().position(|b| *b == b'\n')
                {
                    let end = state.scanned + relative + 1;
                    let line = String::from_utf8_lossy(&state.buf[state.consumed..end]);
                    state
                        .ready
                        .extend((state.parse_line)(line.trim_end_matches(['\r', '\n'])));
                    state.consumed = end;
                    state.scanned = end;
                    continue;
                }

                if state.consumed > 0 {
                    state.buf.drain(..state.consumed);
                    state.consumed = 0;
                }
                state.scanned = state.buf.len();
                match state.stream.next().await {
                    Some(Ok(bytes)) => {
                        state.buf.extend_from_slice(bytes.as_ref());
                    }
                    Some(Err(e)) => {
                        state.done = true;
                        return Some((Err(ProviderError::Stream(e.to_string())), state));
                    }
                    None => {
                        state.done = true;
                        let rest = std::mem::take(&mut state.buf);
                        let rest = String::from_utf8_lossy(&rest);
                        let rest = rest.trim();
                        if !rest.is_empty() {
                            state.ready.extend((state.parse_line)(rest));
                        }
                    }
                }
            }
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::types::DeltaType;
    use futures::StreamExt;

    #[tokio::test]
    async fn reassembles_split_sse_lines() {
        let chunks: Vec<Result<Vec<u8>, reqwest::Error>> = vec![
            Ok(b"data: {\"choices\":[{\"delta\":{\"content\":\"he\"}}]}\n".to_vec()),
            Ok(b"data: {\"choices\":[{\"del".to_vec()),
            Ok(b"ta\":{\"content\":\"llo\"}}]}\n".to_vec()),
        ];
        let byte_stream = futures::stream::iter(chunks);
        let parse = |line: &str| -> Option<StreamDelta> {
            let line = line.trim();
            if !line.starts_with("data: ") {
                return None;
            }
            let data = line.strip_prefix("data: ")?;
            let v: serde_json::Value = serde_json::from_str(data).ok()?;
            let text = v["choices"][0]["delta"]["content"].as_str()?.to_string();
            Some(StreamDelta {
                content_index: 0,
                r#type: DeltaType::Text { text },
            })
        };
        let mut out = Vec::new();
        let mut s = Box::pin(sse_delta_stream(byte_stream, parse));
        while let Some(item) = s.next().await {
            out.push(item.unwrap());
        }
        assert_eq!(out.len(), 2);
        match &out[0].r#type {
            DeltaType::Text { text } => assert_eq!(text, "he"),
            _ => panic!("expected text"),
        }
        match &out[1].r#type {
            DeltaType::Text { text } => assert_eq!(text, "llo"),
            _ => panic!("expected text"),
        }
    }

    #[tokio::test]
    async fn preserves_all_utf8_split_boundaries() {
        let text = "café ☕ 🚀";
        let line = format!("data: {text}\r\n");
        for split in 0..=line.len() {
            let (a, b) = line.as_bytes().split_at(split);
            let chunks: Vec<Result<_, reqwest::Error>> = vec![Ok(a), Ok(b)];
            let stream = sse_delta_stream(futures::stream::iter(chunks), |line| {
                Some(StreamDelta {
                    content_index: 0,
                    r#type: DeltaType::Text {
                        text: line.strip_prefix("data: ")?.into(),
                    },
                })
            });
            let deltas = stream.collect::<Vec<_>>().await;
            assert_eq!(deltas.len(), 1, "split at byte {split}");
            assert!(
                matches!(&deltas[0], Ok(StreamDelta { r#type: DeltaType::Text { text: got }, .. }) if got == text)
            );
        }
    }
}
