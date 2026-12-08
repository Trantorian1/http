//! HTTP/1.1 server implementation.
//!
//! [`Server`]s are implemented as stateless message handlers: every [`Server::process`] call
//! creates per-request buffers backed by the server's [`Arena`], which are reclaimed in reverse
//! allocation order once the request completes. This makes it easy to spawn instances across
//! multiple threads in order to support concurrent request handling without any form of locking
//! or memory contention — each thread owning its own [`Server`].

#[cfg(feature = "nightly")]
use std::vec::Vec;

#[cfg(not(feature = "nightly"))]
use allocator_api2::vec::Vec;
use http_alloc::arena::Arena;
use http_primitives::prelude::*;

mod request;
mod response;

pub use request::*;
pub use response::*;

/// HTTP/1.1 server instance, handles connection responses and ensures proper flushing between
/// requests.
///
/// Note that servers only handle message responses. Request must instead be fed manually from a
/// separate [`TcpListener`] using [`process`].
///
/// [`TcpListener`]: std::net::TcpListener
/// [`process`]: Self::process
#[derive(Debug)]
pub struct Server {
    arena: Arena,
}

impl Server {
    /// Creates a new server instance, reserving `size` bytes of arena memory for per-request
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

    /// Processes a stream of bytes into a [`RequestHandle`] which can be used to send back an HTTP
    /// [`Response`].
    pub fn process<'buf, 'stream, RW>(
        &'buf mut self,
        stream: &'stream mut RW,
    ) -> RequestHandle<'buf, 'stream, RW>
    where
        RW: std::io::Read + std::io::Write,
    {
        RequestHandle {
            stream,
            arena: &self.arena,
            // Note: none of these allocate yet. The buffers allocate lazily from the arena during
            // I/O, in the order request → url → response. The fields are declared in the reverse
            // order so the arena is reclaimed LIFO, both by the explicit drops in `respond` and by
            // auto-drop if `respond` is never called.
            buffer_response: BufferForWriting::new(&self.arena),
            buffer_url: Vec::new_in(&self.arena),
            buffer_request: BufferForReading::new(&self.arena),
        }
    }
}

/// TCP input stream parser and response handler.
///
/// The per-request buffers are reclaimed by [`RequestHandle::respond`] in reverse allocation
/// order, after which it is asserted that the arena has fully returned to its resting state: any
/// violation of the ordering contract fails loudly on the very first request instead of leaking
/// silently.
pub struct RequestHandle<'buf, 'stream, RW>
where
    RW: std::io::Read + std::io::Write,
{
    stream: &'stream mut RW,
    arena: &'buf Arena,
    // Declared in the reverse of the lazy allocation order (request → url → response), so that
    // dropping the fields in order reclaims the arena LIFO.
    buffer_response: BufferForWriting<'buf>,
    buffer_url: Vec<u8, &'buf Arena>,
    buffer_request: BufferForReading<'buf>,
}

impl<RW> RequestHandle<'_, '_, RW>
where
    RW: std::io::Read + std::io::Write,
{
    /// Respond to a TCP [`Request`].
    ///
    /// # Panics
    ///
    /// Panics if the arena did not fully reclaim the per-request buffers.
    pub fn respond(mut self, f: fn(RequestInfo<'_>, Response<'_, '_, RW>) -> std::io::Result<()>) {
        let request = Request::new(
            &mut self.buffer_request,
            &mut self.buffer_url,
            &mut *self.stream,
        );

        let res = match request.process() {
            Err(status) => Response::new(&mut self.buffer_response, &mut *self.stream)
                .with_status_code(status)
                .send(),
            Ok(info) => {
                let response = Response::new(&mut self.buffer_response, &mut *self.stream);
                f(info, response)
            },
        };

        if let Err(err) = res {
            tracing::error!("Failed to send data back to TCP stream: {err}");
        }

        // Reclaim the per-request buffers in reverse allocation order, so the arena pops them
        // back off its head.
        drop(self.buffer_response);
        drop(self.buffer_url);
        drop(self.buffer_request);

        assert!(
            self.arena.is_empty(),
            "arena did not fully reclaim the per-request buffers"
        );
    }
}

impl<RW> std::fmt::Debug for RequestHandle<'_, '_, RW>
where
    RW: std::io::Read + std::io::Write,
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RequestHandle")
            .field("buffer_request", &self.buffer_request)
            .field("buffer_response", &self.buffer_response)
            .field("buffer_url", &self.buffer_url)
            .finish()
    }
}

#[cfg(test)]
mod test {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use http_primitives::prelude::*;

    use super::Server;
    use crate::client::Client;

    /// Ensures the server's arena is fully reclaimed after a request is responded to.
    ///
    /// This lives next to [`Server`] so it can assert on the private `arena` field directly,
    /// without leaking any internal data through the public API. It deliberately duplicates the
    /// reclamation assertion inside [`RequestHandle::respond`]: if that assertion is ever removed
    /// by a future refactor, this test still catches a leak.
    #[test]
    fn reclaims_arena_after_request() {
        let mut client = Client::new(16 * KB).unwrap();
        let mut server = Server::new(32 * KB).unwrap();

        let mut stream_backing = [0; 1024];
        let mut stream = ByteStream::new(&mut stream_backing);

        client
            .request(&mut stream)
            .get()
            .target(b"/")
            .send()
            .expect("send should not fail");

        server.process(&mut stream).respond(|_request, response| {
            response
                .with_status_code(Status::Ok)
                .send()
                .expect("send should not fail");

            Ok(())
        });

        assert!(
            server.arena.is_empty(),
            "arena should be fully reclaimed after responding to a request"
        );
    }
}
