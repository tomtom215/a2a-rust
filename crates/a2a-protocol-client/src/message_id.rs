// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A fresh message id.

use a2a_protocol_types::MessageId;

/// A new message id: a random UUID (version 4), as a [`MessageId`].
///
/// Every message a client sends needs one that has not been used before (spec
/// §4.1.4), and nothing in the SDK made one, so the docs hard-coded `"m1"` or
/// told the reader to add `uuid`. A fixed id is wrong the second time it is
/// sent: a server that deduplicates on it answers the first message again.
///
/// ```
/// use a2a_protocol_client::new_message_id;
/// use a2a_protocol_types::{Message, MessageSendParams};
///
/// let params = MessageSendParams::new(Message::user_text(new_message_id(), "hello"));
/// assert!(!params.message.as_ref().unwrap().id.as_ref().is_empty());
/// assert_ne!(new_message_id(), new_message_id());
/// ```
#[must_use]
pub fn new_message_id() -> MessageId {
    MessageId::new(uuid::Uuid::new_v4().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A UUID in its hyphenated form, version 4, and never the same twice.
    #[test]
    fn ids_are_distinct_version_4_uuids() {
        let a = new_message_id();
        let b = new_message_id();
        assert_ne!(a, b);
        let parsed = uuid::Uuid::parse_str(a.as_ref()).expect("a UUID");
        assert_eq!(parsed.get_version_num(), 4, "{a}");
        assert_eq!(a.as_ref().len(), 36, "hyphenated: {a}");
    }
}
