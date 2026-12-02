// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! What the parser retains, and what it costs to retain it: the event size
//! limit charged for every byte an event keeps (R-002).

use super::*;

/// Feeds `input` in chunks of `chunk` bytes into a parser limited to
/// `limit`, draining after each, and names each outcome: a frame by its
/// data, a refused event by the size it reached.
fn outcomes(limit: usize, input: &[u8], chunk: usize) -> Vec<String> {
    let mut p = SseParser::with_max_event_size(limit);
    let mut got = Vec::new();
    for piece in input.chunks(chunk.max(1)) {
        p.feed(piece);
        while let Some(item) = p.next_frame() {
            got.push(match item {
                Ok(frame) => {
                    assert!(
                        frame.data.len() <= limit,
                        "a frame of {} bytes passed a limit of {limit}",
                        frame.data.len()
                    );
                    frame.data
                }
                Err(SseParseError::EventTooLarge { actual, .. }) => format!("too large {actual}"),
                Err(e) => e.to_string(),
            });
        }
    }
    got
}

// ── R-002: every retained byte is charged ────────────────────────────────
//
// Until this change only the values were charged: the LF the data buffer
// keeps between two `data` lines was free, and an empty `data:` line cost
// nothing while it still grew the event. An event that never ended could
// grow without passing its limit.

/// Two lines whose values fill the limit exactly hold one byte more, the
/// LF between them: the event is refused, at that size, and the next one
/// parses.
#[test]
fn the_newline_between_data_lines_counts_against_the_limit() {
    let input = b"data: abcdefgh\ndata: abcdefgh\n\ndata: ok\n\n";
    assert_eq!(outcomes(16, input, input.len()), ["too large 17", "ok"]);
}

/// Empty `data:` lines cost their LF: an event of them is refused once it
/// would hold more than the limit, its remaining lines are skipped to its
/// blank line, and the parser recovers.
#[test]
fn empty_data_lines_count_against_the_limit() {
    let mut input = b"data: x\n".to_vec();
    for _ in 0..1000 {
        input.extend_from_slice(b"data:\n");
    }
    input.extend_from_slice(b"\ndata: after\n\n");
    assert_eq!(outcomes(16, &input, input.len()), ["too large 17", "after"]);
}

/// An event of one empty `data:` line holds nothing and is valid under any
/// limit; a second one holds a LF, which a zero limit refuses and a limit
/// of one admits.
#[test]
fn an_empty_data_event_is_valid_under_any_limit() {
    assert_eq!(outcomes(0, b"data:\n\n", 64), [""]);
    assert_eq!(outcomes(1, b"data:\ndata:\n\n", 64), ["\n"]);
    assert_eq!(
        outcomes(0, b"data:\ndata:\n\ndata:\n\n", 64),
        ["too large 1", ""]
    );
}

/// The charge does not depend on how the bytes arrive or end their lines:
/// CRLF, CR and LF, behind a BOM, whole or split anywhere.
#[test]
fn the_charge_holds_across_terminators_and_chunk_splits() {
    let inputs: [&[u8]; 3] = [
        b"\xEF\xBB\xBFdata: abcdefgh\r\ndata: abcdefgh\r\n\r\ndata: ok\r\n\r\n",
        b"\xEF\xBB\xBFdata: abcdefgh\rdata: abcdefgh\r\rdata: ok\r\r",
        b"\xEF\xBB\xBFdata: abcdefgh\ndata: abcdefgh\n\ndata: ok\n\n",
    ];
    for input in inputs {
        for chunk in [1, 2, 3, 7, input.len()] {
            assert_eq!(
                outcomes(16, input, chunk),
                ["too large 17", "ok"],
                "{:?} in chunks of {chunk}",
                String::from_utf8_lossy(input)
            );
        }
    }
}

// ── R-019: a frame bound of zero ─────────────────────────────────────────
//
// `with_max_queued_frames(0)` set a queue that could hold nothing: parsing
// stopped before the first byte and never resumed, so every byte waited in
// the backlog until it overflowed, and no frame was ever delivered.

/// Takes every item `p` has ready, in order: a frame by its data, an error
/// by its message.
fn taken(p: &mut SseParser) -> Vec<String> {
    std::iter::from_fn(|| p.next_frame())
        .map(|item| item.map_or_else(|e| e.to_string(), |frame| frame.data))
        .collect()
}

/// A bound of zero is a bound of one: frames are delivered, one at a time,
/// in order, and none is lost.
#[test]
fn a_frame_bound_of_zero_is_one() {
    let mut p = SseParser::new().with_max_queued_frames(0);
    p.feed(b"data: a\n\ndata: b\n\n");
    assert_eq!(p.pending_count(), 1, "one frame is parsed, not none");
    p.feed(b"data: c\n\n");
    assert_eq!(taken(&mut p), ["a", "b", "c"]);
}
