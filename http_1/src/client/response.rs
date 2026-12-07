use http_alloc::arena::Arena;
use http_primitives::prelude::*;

use crate::prelude::*;

/// Parses HTTP/1.1 [Server] response messages.
pub struct Response<'buf, 'reader, R>
where
    R: std::io::Read,
{
    buffer: BufferForReading<&'buf Arena>,
    stream: &'reader mut R,
}

impl<'buf, 'reader, R> Response<'buf, 'reader, R>
where
    R: std::io::Read,
{
    /// Creates a new response handler.
    pub fn new(buffer: BufferForReading<&'buf Arena>, stream: &'reader mut R) -> Self {
        Self { buffer, stream }
    }

    /// Tries to parse the associated HTTP/1.1 stream into a [`ResponseInfo`] `struct`.
    ///
    /// # Errors
    ///
    /// Returns an error [`Status`] code if parsing the [`Server`]'s response fails.
    pub fn process(mut self) -> Result<ResponseInfo<'buf>, Status> {
        let (protocol, status) = self.buffer.read_in(self.stream, |reader| {
            let protocol = reader.read(parsers::protocol)?;

            reader.read(parsers::sp)?;

            let status = reader.read(parsers::status)?;

            // TODO: add status message parsing

            Ok((protocol, status))
        })?;

        Ok(ResponseInfo {
            buffer: self.buffer,
            protocol,
            status,
        })
    }
}

impl<R> std::fmt::Debug for Response<'_, '_, R>
where
    R: std::io::Read,
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Response")
            .field("buffer", &self.buffer)
            .finish()
    }
}

/// Zero-copy response fields.
///
/// The backing buffer is reclaimed when the `struct` is dropped, returning its memory to the
/// arena.
pub struct ResponseInfo<'buf> {
    buffer: BufferForReading<&'buf Arena>,

    protocol: std::ops::Range<usize>,
    status: std::ops::Range<usize>,
}

impl ResponseInfo<'_> {
    #[must_use]
    /// Returns the HTTP protocol in use.
    pub fn protocol(&self) -> &[u8] {
        &self.buffer[self.protocol.clone()]
    }

    #[must_use]
    /// Returns the response [Status] code.
    pub fn status(&self) -> &[u8] {
        &self.buffer[self.status.clone()]
    }
}

impl std::fmt::Debug for ResponseInfo<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResponseInfo")
            .field(
                "protocol",
                &std::str::from_utf8(self.protocol()).unwrap_or_default(),
            )
            .field(
                "status",
                &std::str::from_utf8(self.status()).unwrap_or_default(),
            )
            .finish()
    }
}
