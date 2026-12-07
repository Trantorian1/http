use http_alloc::arena::Arena;
use http_primitives::prelude::*;

use crate::prelude::*;

/// A [`Client`] request to be sent out to an HTTP/1.1 [Server].
pub struct Request<'buf, 'writer, W>
where
    W: std::io::Write,
{
    arena: &'buf Arena,
    buffer: BufferForWriting<&'buf Arena>,
    stream: &'writer mut W,
}

impl<'buf, 'writer, W> Request<'buf, 'writer, W>
where
    W: std::io::Write,
{
    /// Creates a new request builder.
    pub fn new(
        arena: &'buf Arena,
        buffer: BufferForWriting<&'buf Arena>,
        stream: &'writer mut W,
    ) -> Self {
        Self {
            arena,
            buffer,
            stream,
        }
    }

    /// Creates a new [`GET`] [`RequestLine`].
    ///
    /// [`GET`]: methods::GET
    #[must_use]
    pub fn get<'payload>(self) -> RequestLine<'buf, 'payload, 'writer, W> {
        RequestLine::get(self.arena, self.buffer, self.stream)
    }
}

impl<W> std::fmt::Debug for Request<'_, '_, W>
where
    W: std::io::Write,
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Request")
            .field("buffer", &self.buffer)
            .finish()
    }
}

/// See [RFC9112], request line.
///
/// > _"A request-line begins with a method token, followed by a single space (SP), the request
/// > target, and another single space (SP), and ends with the protocol version."_
/// >
/// > ```text
/// > request-line   = method SP request-target SP HTTP-version
/// > ```
/// >
/// > _"Although the request-line grammar rule requires that each of the component elements be
/// > separated by a single SP octet, recipients **MAY** instead parse on whitespace-delimited word
/// > boundaries and, aside from the CRLF terminator, treat any form of whitespace as the SP
/// > separator while ignoring preceding or trailing whitespace; such whitespace includes one or
/// > more of the following octets: SP, HTAB, VT (%x0B), FF (%x0C), or bare CR. However, lenient
/// > parsing can result in request smuggling security vulnerabilities if there are multiple
/// > recipients of the message and each has its own unique interpretation of robustness (see
/// > [Section 11.2])."_
///
/// [RFC9112]: https://datatracker.ietf.org/doc/html/rfc9112#name-request-line
/// [Section 11.2]: https://datatracker.ietf.org/doc/html/rfc9112#request.smuggling
pub struct RequestLine<'buf, 'payload, 'writer, W>
where
    W: std::io::Write,
{
    arena: &'buf Arena,
    buffer: BufferForWriting<&'buf Arena>,
    stream: &'writer mut W,

    method: &'static [u8],
    target: &'payload [u8],
}

impl<'buf, 'payload, 'writer, W> RequestLine<'buf, 'payload, 'writer, W>
where
    W: std::io::Write,
{
    /// Crates a new [`GET`] request line.
    ///
    /// [`GET`]: methods::GET
    pub fn get(
        arena: &'buf Arena,
        buffer: BufferForWriting<&'buf Arena>,
        stream: &'writer mut W,
    ) -> Self {
        Self {
            arena,
            buffer,
            stream,

            method: methods::GET,
            target: b"/",
        }
    }

    /// Sets the target of the request.
    ///
    /// By default the target is set to '/'.
    #[must_use]
    pub fn target(mut self, target: &'payload [u8]) -> Self {
        self.target = target;
        self
    }

    /// Sends out the request.
    ///
    /// Keep in mind that sending requests is not automatic: method requests will not be sent out
    /// unless you call this function!
    ///
    /// # Errors
    ///
    /// Errors in case writing to the underlying stream fails.
    ///
    /// # Panics
    ///
    /// Panics if the arena did not fully reclaim the per-request buffer.
    pub fn send(mut self) -> std::io::Result<()> {
        self.buffer.write_out(self.stream, |writer| {
            writer.write(self.method)?;
            writer.write(SP)?;
            writer.write(self.target)?;
            writer.write(SP)?;
            writer.write(PROTOCOL)?;
            writer.write(CRLF)?;
            writer.write(CRLF)?;
            Ok(())
        })?;

        // Reclaim the per-request buffer so the arena can pop it back off its head.
        drop(self.buffer);

        assert!(
            self.arena.is_empty(),
            "arena did not fully reclaim the per-request buffer"
        );

        Ok(())
    }
}

impl<W> std::fmt::Debug for RequestLine<'_, '_, '_, W>
where
    W: std::io::Write,
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Request")
            .field("buffer", &self.buffer)
            .field("method", &self.method)
            .field("target", &self.target)
            .finish()
    }
}
