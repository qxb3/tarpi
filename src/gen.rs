//! Messages a running generation sends back to the UI.

pub enum GenEvent {
    /// A piece of the reply, and how many streamed tokens it carries: one
    /// streamed line is one token as the server sent it (counted in
    /// `conn::run`, through the leak guard). 0 = not counted (a reply that
    /// was not streamed arrives whole, with no tokens to detect).
    Chunk(String, usize),
    /// Token counts the backend reported for this request.
    Usage(crate::conn::Usage),
    /// A piece of the model's reasoning (thinking), kept apart from the
    /// reply text: shown dimmed and stored on the message, never sent back
    /// as part of the reply (see `conn::Piece::Reason`).
    Reason(String),
    /// One complete tool call requested by the model (all deltas merged).
    ToolCall(crate::tools::ToolCall),
    Done,
    Error(String),
}

/// `(generation id, event)` so stale events from an aborted request can be ignored.
pub type GenMsg = (u64, GenEvent);
