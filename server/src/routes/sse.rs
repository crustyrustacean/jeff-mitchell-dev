// src/routes/sse.rs
//! Datastar responses: Server-Sent Events carrying patch events.

use actix_sse::{Event, Sse};
use actix_web::Responder;
use datastar::DatastarEvent;

/// Streams Datastar events as an SSE response.
///
/// A handler returns `Result<impl Responder, actix_web::Error>`; failures go
/// through `?` as error types implementing [`actix_web::ResponseError`], so a
/// handler never needs two success types.
pub(crate) fn datastar_sse<I>(events: I) -> impl Responder
where
    I: IntoIterator<Item = DatastarEvent>,
    I::IntoIter: 'static,
{
    Sse::from_infallible_stream(tokio_stream::iter(events.into_iter().map(Event::from)))
}
