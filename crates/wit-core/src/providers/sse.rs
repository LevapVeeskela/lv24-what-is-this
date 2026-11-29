//! Byte-buffered Server-Sent Events decoder (Task 5, package A).

/// One parsed SSE block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    /// Value of the `event:` field, when present.
    pub event: Option<String>,
    /// Joined `data:` lines (`\n`-separated).
    pub data: String,
}

/// Buffered SSE decoder: `push` bytes, get complete events back.
///
/// Split points may land mid-chunk, so incoming bytes accumulate until a
/// blank-line delimiter (`\n\n` or `\r\n\r\n`) completes a block.
#[derive(Debug, Default)]
pub struct SseDecoder {
    buf: Vec<u8>,
}

impl SseDecoder {
    /// Feed a chunk; returns the events completed by this chunk.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<SseEvent> {
        self.buf.extend_from_slice(chunk);
        self.drain_complete()
    }

    /// Drain a final trailing block that has no blank-line terminator.
    ///
    /// Lenient: complete blocks still buffered are split normally, then any
    /// non-blank remainder is parsed as one last block. A blank-only
    /// remainder (e.g. a lone trailing newline) dispatches nothing.
    pub fn finish(&mut self) -> Vec<SseEvent> {
        let mut events = self.drain_complete();
        if self.buf.is_empty() {
            return events;
        }
        let rest = std::mem::take(&mut self.buf);
        if rest.iter().all(|b| matches!(b, b'\r' | b'\n')) {
            return events;
        }
        events.extend(parse_block(&rest));
        events
    }

    /// Split off every block terminated by a complete blank-line delimiter.
    fn drain_complete(&mut self) -> Vec<SseEvent> {
        let mut events = Vec::new();
        let mut start = 0;
        while let Some((rel, len)) = find_delimiter(&self.buf[start..]) {
            let end = start + rel;
            events.extend(parse_block(&self.buf[start..end]));
            start = end + len;
        }
        self.buf.drain(..start);
        events
    }
}

/// Locate the earliest blank-line delimiter: `(offset, length)`.
fn find_delimiter(buf: &[u8]) -> Option<(usize, usize)> {
    let crlf = buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|pos| (pos, 4));
    let lf = buf
        .windows(2)
        .position(|w| w == b"\n\n")
        .map(|pos| (pos, 2));
    match (crlf, lf) {
        (Some((a, _)), Some((b, _))) if b < a => lf,
        (Some(_), _) => crlf,
        (None, lf) => lf,
    }
}

/// Parse one delimiter-stripped block. Returns `None` when the block carries
/// no `data:` lines (comments only, `event:` only, or empty).
fn parse_block(block: &[u8]) -> Option<SseEvent> {
    let text = String::from_utf8_lossy(block);
    let mut event: Option<String> = None;
    let mut data: Vec<String> = Vec::new();
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.is_empty() || line.starts_with(':') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("data:") {
            // Trim exactly one leading space; an empty `data:` stays `""`.
            data.push(rest.strip_prefix(' ').unwrap_or(rest).to_string());
        } else if let Some(rest) = line.strip_prefix("event:") {
            event = Some(rest.strip_prefix(' ').unwrap_or(rest).to_string());
        }
        // Other fields (`id:`, `retry:`, …) are ignored.
    }
    if data.is_empty() {
        None
    } else {
        Some(SseEvent {
            event,
            data: data.join("\n"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_events_split_across_chunks() {
        let mut d = SseDecoder::default();
        assert!(d.push(b"data: {\"a\":").is_empty());
        let events = d.push(b"1}\n\n");
        assert_eq!(
            events,
            vec![SseEvent {
                event: None,
                data: "{\"a\":1}".into()
            }]
        );
    }

    #[test]
    fn handles_crlf_comments_multiline_data_and_multiple_events() {
        let mut d = SseDecoder::default();
        let events =
            d.push(b"event: x\r\ndata: one\r\ndata: two\r\n\r\n: keepalive\n\ndata: three\n\n");
        assert_eq!(
            events,
            vec![
                SseEvent {
                    event: Some("x".into()),
                    data: "one\ntwo".into()
                },
                SseEvent {
                    event: None,
                    data: "three".into()
                }
            ]
        );
    }

    #[test]
    fn empty_data_line_yields_empty_string() {
        let mut d = SseDecoder::default();
        let events = d.push(b"data:\n\n");
        assert_eq!(
            events,
            vec![SseEvent {
                event: None,
                data: String::new()
            }]
        );
    }

    #[test]
    fn comment_only_block_dispatches_nothing() {
        let mut d = SseDecoder::default();
        assert!(d.push(b": keepalive\n\n").is_empty());
    }

    #[test]
    fn finish_parses_trailing_block_without_terminator() {
        let mut d = SseDecoder::default();
        assert!(d.push(b"data: partial").is_empty());
        assert_eq!(
            d.finish(),
            vec![SseEvent {
                event: None,
                data: "partial".into()
            }]
        );
    }

    #[test]
    fn finish_on_empty_decoder_yields_nothing() {
        let mut d = SseDecoder::default();
        assert!(d.finish().is_empty());
        // A lone trailing newline is blank-only and dispatches nothing.
        assert!(d.push(b"\n").is_empty());
        assert!(d.finish().is_empty());
    }

    #[test]
    fn delimiter_split_across_chunks_is_buffered() {
        let mut d = SseDecoder::default();
        assert!(d.push(b"data: x\r\n\r").is_empty());
        assert_eq!(
            d.push(b"\n"),
            vec![SseEvent {
                event: None,
                data: "x".into()
            }]
        );
    }

    #[test]
    fn invalid_utf8_is_lossy_not_panic() {
        let mut d = SseDecoder::default();
        let events = d.push(b"data: \xff\xfe\n\n");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event, None);
        assert!(
            events[0].data.contains('\u{FFFD}'),
            "invalid bytes become U+FFFD: {:?}",
            events[0].data
        );
    }

    #[test]
    fn mixed_line_endings_split_correctly() {
        let mut d = SseDecoder::default();
        assert_eq!(
            d.push(b"data: a\r\n\ndata: b\n\n"),
            vec![
                SseEvent {
                    event: None,
                    data: "a".into()
                },
                SseEvent {
                    event: None,
                    data: "b".into()
                },
            ]
        );
        assert_eq!(
            d.push(b"data: c\n\r\n\r\n"),
            vec![SseEvent {
                event: None,
                data: "c".into()
            }]
        );
    }
}
