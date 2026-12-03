//! Byte-buffered Server-Sent Events decoder (Task 5, package A).

use crate::error::{Result, WitError};

/// Maximum bytes for one SSE event (complete block or pending buffer).
///
/// Bounds the decoder buffer so a provider streaming without a blank-line
/// delimiter cannot exhaust memory (spec §13 response caps).
pub const MAX_SSE_EVENT_BYTES: usize = 4 * 1024 * 1024;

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
/// blank-line delimiter (`\n\n` or `\r\n\r\n`) completes a block. Any single
/// event (complete block) or the pending buffer larger than
/// [`MAX_SSE_EVENT_BYTES`] is rejected with [`WitError::Provider`] instead
/// of growing without bound.
#[derive(Debug, Default)]
pub struct SseDecoder {
    buf: Vec<u8>,
    // Earliest possible delimiter start not yet fully examined.
    scan: usize,
}

impl SseDecoder {
    /// Feed a chunk; returns the events completed by this chunk.
    ///
    /// Errors when a complete event or the remaining pending buffer exceeds
    /// [`MAX_SSE_EVENT_BYTES`]. A single chunk larger than the cap is
    /// rejected before it is copied into the buffer; the post-extend checks
    /// below stay as defense-in-depth.
    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<SseEvent>> {
        if chunk.len() > MAX_SSE_EVENT_BYTES {
            return Err(oversized_event_error());
        }
        self.buf.extend_from_slice(chunk);
        self.drain_complete()
    }

    /// Drain a final trailing block that has no blank-line terminator.
    ///
    /// Lenient: complete blocks still buffered are split normally, then any
    /// non-blank remainder is parsed as one last block. A blank-only
    /// remainder (e.g. a lone trailing newline) dispatches nothing. Errors
    /// when a complete event or the unterminated remainder exceeds
    /// [`MAX_SSE_EVENT_BYTES`].
    pub fn finish(&mut self) -> Result<Vec<SseEvent>> {
        let mut events = self.drain_complete()?;
        if self.buf.is_empty() {
            return Ok(events);
        }
        self.scan = 0;
        let rest = std::mem::take(&mut self.buf);
        if rest.iter().all(|b| matches!(b, b'\r' | b'\n')) {
            return Ok(events);
        }
        if rest.len() > MAX_SSE_EVENT_BYTES {
            return Err(oversized_event_error());
        }
        events.extend(parse_block(&rest));
        Ok(events)
    }

    /// Split off every block terminated by a complete blank-line delimiter.
    fn drain_complete(&mut self) -> Result<Vec<SseEvent>> {
        let mut events = Vec::new();
        let mut start = 0;
        while let Some((rel, len)) = find_delimiter(&self.buf[self.scan..]) {
            let end = self.scan + rel;
            if end - start > MAX_SSE_EVENT_BYTES {
                return Err(oversized_event_error());
            }
            events.extend(parse_block(&self.buf[start..end]));
            start = end + len;
            self.scan = start;
        }
        // Retain at most three previously scanned bytes for a delimiter
        // split across chunks. Never rescan the entire pending event.
        self.scan = self.buf.len().saturating_sub(3).max(start) - start;
        self.buf.drain(..start);
        if self.buf.len() > MAX_SSE_EVENT_BYTES {
            return Err(oversized_event_error());
        }
        Ok(events)
    }
}

/// [`WitError::Provider`] for an event larger than [`MAX_SSE_EVENT_BYTES`].
fn oversized_event_error() -> WitError {
    WitError::Provider(format!("SSE event exceeded {MAX_SSE_EVENT_BYTES} bytes"))
}

/// Locate the earliest blank-line delimiter: `(offset, length)`.
fn find_delimiter(buf: &[u8]) -> Option<(usize, usize)> {
    for (pos, byte) in buf.iter().enumerate() {
        let tail = &buf[pos..];
        match byte {
            b'\r' if tail.starts_with(b"\r\n\r\n") => return Some((pos, 4)),
            b'\n' if tail.starts_with(b"\n\n") => return Some((pos, 2)),
            _ => {}
        }
    }
    None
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
        assert!(d.push(b"data: {\"a\":").unwrap().is_empty());
        let events = d.push(b"1}\n\n").unwrap();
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
        let events = d
            .push(b"event: x\r\ndata: one\r\ndata: two\r\n\r\n: keepalive\n\ndata: three\n\n")
            .unwrap();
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
        let events = d.push(b"data:\n\n").unwrap();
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
        assert!(d.push(b": keepalive\n\n").unwrap().is_empty());
    }

    #[test]
    fn finish_parses_trailing_block_without_terminator() {
        let mut d = SseDecoder::default();
        assert!(d.push(b"data: partial").unwrap().is_empty());
        assert_eq!(
            d.finish().unwrap(),
            vec![SseEvent {
                event: None,
                data: "partial".into()
            }]
        );
    }

    #[test]
    fn finish_on_empty_decoder_yields_nothing() {
        let mut d = SseDecoder::default();
        assert!(d.finish().unwrap().is_empty());
        // A lone trailing newline is blank-only and dispatches nothing.
        assert!(d.push(b"\n").unwrap().is_empty());
        assert!(d.finish().unwrap().is_empty());
    }

    #[test]
    fn delimiter_split_across_chunks_is_buffered() {
        let mut d = SseDecoder::default();
        assert!(d.push(b"data: x\r\n\r").unwrap().is_empty());
        assert_eq!(
            d.push(b"\n").unwrap(),
            vec![SseEvent {
                event: None,
                data: "x".into()
            }]
        );
    }

    #[test]
    fn fragmented_stream_matches_bulk_decoding() {
        let mut input = b"data: ".to_vec();
        input.extend(std::iter::repeat_n(b'x', 32_768));
        input.extend_from_slice(b"\r\n\r\ndata: second\n\n");
        let expected = SseDecoder::default().push(&input).unwrap();
        for size in [1, 2, 3, 7, 1024] {
            let mut decoder = SseDecoder::default();
            let mut events = Vec::new();
            for chunk in input.chunks(size) {
                events.extend(decoder.push(chunk).unwrap());
                assert!(decoder.buf.len() - decoder.scan <= 3);
            }
            events.extend(decoder.finish().unwrap());
            assert_eq!(events, expected);
        }
    }

    #[test]
    fn invalid_utf8_is_lossy_not_panic() {
        let mut d = SseDecoder::default();
        let events = d.push(b"data: \xff\xfe\n\n").unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event, None);
        assert!(
            events[0].data.contains('\u{FFFD}'),
            "invalid bytes become U+FFFD: {:?}",
            events[0].data
        );
    }

    #[test]
    fn single_oversized_chunk_rejected_before_buffering() {
        let mut d = SseDecoder::default();
        let chunk = vec![b'x'; MAX_SSE_EVENT_BYTES + 1];
        let err = d.push(&chunk).unwrap_err().to_string();
        assert!(
            err.contains("SSE event exceeded 4194304 bytes"),
            "single oversized chunk must error with the cap message: {err}"
        );
        // The rejected chunk was never buffered: the decoder still works.
        assert!(d.push(b"data: ok\n\n").unwrap().len() == 1);
    }

    #[test]
    fn oversized_complete_block_errors() {
        let mut d = SseDecoder::default();
        let mut block = vec![b'x'; MAX_SSE_EVENT_BYTES + 1];
        block.extend_from_slice(b"\n\n");
        let mut prefixed = b"data: ".to_vec();
        prefixed.extend_from_slice(&block);
        let err = d.push(&prefixed).unwrap_err().to_string();
        assert!(
            err.contains(&MAX_SSE_EVENT_BYTES.to_string()),
            "error must name the cap: {err}"
        );
    }

    #[test]
    fn oversized_pending_buffer_errors() {
        let mut d = SseDecoder::default();
        // No blank-line delimiter: the pending buffer grows past the cap.
        let chunk = vec![b'x'; MAX_SSE_EVENT_BYTES + 1];
        let err = d.push(&chunk).unwrap_err().to_string();
        assert!(
            err.contains(&MAX_SSE_EVENT_BYTES.to_string()),
            "error must name the cap: {err}"
        );
    }

    #[test]
    fn oversized_unterminated_remainder_errors() {
        let mut d = SseDecoder::default();
        // No blank-line delimiter anywhere: the pending buffer grows past
        // the cap across two pushes, erroring on the second.
        let half = vec![b'x'; MAX_SSE_EVENT_BYTES / 2];
        assert!(d.push(&half).unwrap().is_empty());
        let chunk = vec![b'y'; MAX_SSE_EVENT_BYTES];
        let err = d.push(&chunk).unwrap_err().to_string();
        assert!(
            err.contains("SSE event exceeded"),
            "error must name the overflow: {err}"
        );
        // A single oversized chunk is rejected before buffering, so the
        // decoder is unpoisoned: finish sees an empty buffer and succeeds.
        let mut d2 = SseDecoder::default();
        let big = vec![b'z'; MAX_SSE_EVENT_BYTES + 1];
        assert!(d2.push(&big).is_err());
        assert!(d2.finish().unwrap().is_empty());
        assert_eq!(d2.push(b"data: ok\n\n").unwrap().len(), 1);
    }

    #[test]
    fn event_at_exact_cap_is_accepted() {
        let mut d = SseDecoder::default();
        // A complete block of exactly MAX bytes passes; only > MAX errors.
        let payload_len = MAX_SSE_EVENT_BYTES - "data: \n\n".len();
        let mut block = b"data: ".to_vec();
        block.extend(std::iter::repeat_n(b'x', payload_len));
        block.extend_from_slice(b"\n\n");
        assert_eq!(block.len(), MAX_SSE_EVENT_BYTES);
        let events = d.push(&block).unwrap();
        assert_eq!(events.len(), 1);
    }

    #[test]
    fn seeded_chunk_fuzz_matches_unsplit_decoding() {
        // Seeded corpus: arbitrary malformed bytes plus valid/mixed framing.
        // Split every generated stream into pseudo-random short chunks and
        // require equality to the unsplit reference decode.
        let mut seed = 0x91b6_0423_712a_56edu64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..1000 {
            let mut bytes = Vec::new();
            for _ in 0..(next() % 20 + 1) {
                match next() % 6 {
                    0 => bytes.extend_from_slice(b"event: chunk\r\ndata: a\r\n\r\n"),
                    1 => bytes.extend_from_slice(b"data: x\ndata: y\n\n"),
                    2 => bytes.extend_from_slice(b": comment\r\n\r\n"),
                    3 => bytes.extend_from_slice(b"data: \xff\xfe\n\n"),
                    4 => bytes.extend_from_slice(b"data: tail\r\n"),
                    _ => bytes.extend((0..(next() % 24)).map(|_| next() as u8)),
                }
            }
            let mut reference = SseDecoder::default();
            let mut expected = reference.push(&bytes).unwrap();
            expected.extend(reference.finish().unwrap());
            let mut split = SseDecoder::default();
            let mut actual = Vec::new();
            let mut pos = 0;
            while pos < bytes.len() {
                let end = (pos + (next() % 17 + 1) as usize).min(bytes.len());
                actual.extend(split.push(&bytes[pos..end]).unwrap());
                pos = end;
            }
            actual.extend(split.finish().unwrap());
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn mixed_line_endings_split_correctly() {
        let mut d = SseDecoder::default();
        assert_eq!(
            d.push(b"data: a\r\n\ndata: b\n\n").unwrap(),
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
            d.push(b"data: c\n\r\n\r\n").unwrap(),
            vec![SseEvent {
                event: None,
                data: "c".into()
            }]
        );
    }
}
