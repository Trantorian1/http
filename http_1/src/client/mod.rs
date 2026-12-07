//! HTTP/1.1 zerocopy client for querying local or remote [`Server`]s.
//!
//! [`Server`]: crate::Server

use http_alloc::arena::Arena;
use http_primitives::prelude::*;

mod request;
mod response;

pub use request::*;
pub use response::*;

/// HTTP/1.1 client instance. Sends out requests via an established connection [stream].
///
/// [stream]: std::net::TcpStream
#[derive(Debug)]
pub struct Client {
    arena: Arena,
}

impl Client {
    /// Creates a new client instance, reserving `size` bytes of arena memory for per-request
    /// buffers.
    ///
    /// # Errors
    ///
    /// Returns an I/O error if the arena cannot be allocated.
    pub fn new(size: usize) -> Result<Self, std::io::Error> {
        Ok(Self {
            arena: Arena::new(size)?,
        })
    }

    /// Initializes a new request builder.
    ///
    /// Client requests will be written to the provided bytes stream.
    pub fn request<'buf, 'writer, W: std::io::Write>(
        &'buf mut self,
        stream: &'writer mut W,
    ) -> Request<'buf, 'writer, W> {
        Request::new(&self.arena, BufferForWriting::new(&self.arena), stream)
    }

    /// Initializes a new byte stream decoder which can be used to parse [`Server`] responses.
    ///
    /// [`Server`]: crate::Server
    pub fn response<'buf, 'reader, R: std::io::Read>(
        &'buf mut self,
        stream: &'reader mut R,
    ) -> Response<'buf, 'reader, R> {
        Response::new(BufferForReading::new(&self.arena), stream)
    }
}
