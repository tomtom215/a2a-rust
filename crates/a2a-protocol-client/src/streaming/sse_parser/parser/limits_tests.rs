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
    std::iter::from_fn(|| p.next_frame()).map(named).collect()
}

/// Names an item taken: a frame by its data, an error by its message.
fn named(item: Result<SseFrame, SseParseError>) -> String {
    item.map_or_else(|e| e.to_string(), |frame| frame.data)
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

// ── R-003: draining the backlog is linear ────────────────────────────────
//
// `next_frame` took one frame and then `resume` copied the whole backlog
// into a new `Vec` to parse only until the queue filled again: draining N
// frames that waited copied O(N^2) bytes.

/// Feeds `frames` frames in one chunk to a parser that holds one, drains
/// them, and returns the bytes the backlog copied and the bytes fed.
fn copied_draining(frames: usize) -> (usize, usize) {
    let input = (0..frames).fold(String::new(), |mut input, n| {
        let _ = std::fmt::Write::write_fmt(&mut input, format_args!("data: {n:06}\n\n"));
        input
    });
    let mut p = SseParser::new().with_max_queued_frames(1);
    p.feed(input.as_bytes());
    let got = taken(&mut p);
    assert_eq!(got.len(), frames, "every frame, no overflow");
    (p.copied, input.len())
}

/// Twice the frames cost about twice the copying, not four times, and every
/// byte fed is copied a bounded number of times.
#[test]
fn draining_the_backlog_copies_linearly() {
    let (small, small_fed) = copied_draining(2_000);
    let (large, large_fed) = copied_draining(4_000);
    assert!(
        large * 4 <= small * 9,
        "doubling the frames took the bytes copied from {small} to {large}"
    );
    assert!(
        small <= 2 * small_fed && large <= 2 * large_fed,
        "copied {small} of {small_fed} and {large} of {large_fed} fed"
    );
}

/// A queue of one, a chunk of many frames and feeds between takes: the
/// outcomes, in order, are those of parsing the input whole.
#[test]
fn a_queue_of_one_delivers_what_a_whole_parse_does() {
    let mut input = String::new();
    for n in 0..300 {
        let event = match n % 5 {
            0 => format!("id: {n}\ndata: {n}\n\n"),
            1 => format!("event: e{n}\r\ndata: a\r\ndata: {n}\r\n\r\n"),
            2 => format!(": keep-alive\rdata: {n}\r\r"),
            3 => format!("data: {}\n\n", "x".repeat(40 + n % 30)),
            _ => format!("data:\ndata: {n}\n\n"),
        };
        input.push_str(&event);
    }
    let reference = {
        let mut p = SseParser::with_max_event_size(64);
        p.feed(input.as_bytes());
        taken(&mut p)
    };
    let mut p = SseParser::with_max_event_size(64).with_max_queued_frames(1);
    let mut got = Vec::new();
    let mut rest = input.as_bytes();
    for round in 0.. {
        if rest.is_empty() {
            break;
        }
        let at = [1, 7, 300, 2_000, 5][round % 5].min(rest.len());
        let (piece, tail) = rest.split_at(at);
        p.feed(piece);
        rest = tail;
        for _ in 0..round % 4 {
            got.extend(p.next_frame().map(named));
        }
    }
    got.extend(taken(&mut p));
    assert!(reference.iter().any(|r| r.contains("too large")));
    assert_eq!(got, reference);
}

// ── What the queue holds, in bytes ───────────────────────────────────────
//
// The queue was bounded in frames alone. The last event ID persists across
// events and every frame carries a copy of it, so one long `id` line and a
// run of empty events made the queue hold the ID once per frame: up to the
// frame bound times the line bound (about 64 GiB at the defaults) from a few
// KiB more input than the ID.

/// Bytes of text an item in the queue holds.
fn held(item: &Result<SseFrame, SseParseError>) -> usize {
    item.as_ref().map_or(0, |frame| {
        frame.data.len()
            + frame.id.as_ref().map_or(0, String::len)
            + frame.event_type.as_ref().map_or(0, String::len)
    })
}

/// A 1 MiB ID and 64 empty events: the queue stops taking frames once it
/// holds the default byte bound (one frame more at most), the rest waits,
/// and every frame is still delivered, in order.
#[test]
fn a_long_event_id_does_not_multiply_what_the_queue_holds() {
    let id = "i".repeat(1 << 20);
    let mut p = SseParser::new();
    p.feed(format!("id: {id}\n").as_bytes());
    p.feed("data:\n\n".repeat(64).as_bytes());
    let queued: usize = p.ready.iter().map(held).sum();
    assert!(
        queued < DEFAULT_MAX_EVENT_SIZE + id.len(),
        "the queue holds {queued} bytes in {} frames",
        p.pending_count()
    );
    let mut frames = 0;
    while let Some(item) = p.next_frame() {
        assert_eq!(item.map(|f| f.id.map(|i| i.len())), Ok(Some(id.len())));
        frames += 1;
    }
    assert_eq!(frames, 64);
}

/// A byte bound of 10 and frames of 6: two are queued (the second takes the
/// queue to 12, past the bound), the rest wait, and all arrive in order. A
/// frame larger than the bound is still taken into an empty queue.
#[test]
fn the_byte_bound_pauses_parsing_and_loses_nothing() {
    let mut p = SseParser::new().with_max_queued_bytes(10);
    let input: String = ["aaaaaa", "bbbbbb", "cccccc", "dddddd", "eeeeee"]
        .iter()
        .fold(String::new(), |all, data| all + "data: " + data + "\n\n");
    p.feed(input.as_bytes());
    assert_eq!(p.pending_count(), 2);
    assert_eq!(p.ready.iter().map(held).sum::<usize>(), 12);
    assert_eq!(
        taken(&mut p),
        ["aaaaaa", "bbbbbb", "cccccc", "dddddd", "eeeeee"]
    );
    p.feed(format!("data: {}\n\ndata: z\n\n", "y".repeat(64)).as_bytes());
    assert_eq!(p.pending_count(), 1, "the large frame alone");
    assert_eq!(taken(&mut p), ["y".repeat(64), "z".to_owned()]);
}
