#[cfg(feature = "nightly")]
use std::vec::Vec;

#[cfg(not(feature = "nightly"))]
use allocator_api2::vec::Vec;
use http_alloc::arena::Arena;
use http_primitives::prelude::*;
use http_url::prelude::*;

use crate::prelude::*;

/// The backing size the joined request URL is parsed into.
const URL_CAPACITY: usize = 4 * KB;

/// See [RFC9112], request line.
///
/// > _"A request-line begins with a method token, followed by a single space (SP), the
/// > request-target, and another single space (SP), and ends with the protocol version."_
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
/// Note that since the request implements buffer-based parsing it will fail if the content of the
/// request cannot fit in the target buffer, in which case the server will respond with a
/// [`ContentTooLarge`] status code.
///
/// # Usage
///
/// This struct is not meant to be consumed as is: to read the contents a byte stream request you
/// must first [`process`] it, after which you will be able to read the resulting [`RequestInfo`].
///
/// [RFC9112]: https://datatracker.ietf.org/doc/html/rfc9112#name-request-line
/// [Section 11.2]: https://datatracker.ietf.org/doc/html/rfc9112#request.smuggling
/// [`ContentTooLarge`]: Status::ContentTooLarge
/// [`process`]: Self::process
pub struct Request<'buf, 'arena, 'reader, R>
where
    R: std::io::Read,
{
    buffer_request: &'buf mut BufferForReading<&'arena Arena>,
    buffer_url: &'buf mut Vec<u8, &'arena Arena>,
    stream: &'reader mut R,
}

impl<'buf, 'arena, 'reader, R> Request<'buf, 'arena, 'reader, R>
where
    R: std::io::Read,
{
    /// Initializes a new [`Request`].
    pub fn new(
        buffer_request: &'buf mut BufferForReading<&'arena Arena>,
        buffer_url: &'buf mut Vec<u8, &'arena Arena>,
        stream: &'reader mut R,
    ) -> Self {
        Self {
            buffer_request,
            buffer_url,
            stream,
        }
    }

    /// Parses a byte stream into an HTTP/1.1 request, validating format along the way.
    ///
    /// # Errors
    ///
    /// Returns an error [`Status`] code if [`Client`] request parsing fails.
    pub fn process(self) -> Result<RequestInfo<'buf>, Status> {
        let (method_range, target_range) = self.buffer_request.read_in(self.stream, |reader| {
            let method = reader.read(parsers::method)?;

            reader.read(parsers::sp)?;

            let target = reader.read(parsers::target)?;

            reader.read(parsers::sp)?;
            reader.read(parsers::protocol)?;
            reader.read(parsers::crlf)?;

            // while let Some(header) = reader.read(header)? {
            //     // process header
            // }

            Ok((method, target))
        })?;

        // TODO: this will need to be replaced with proper header parsing
        let mut backing_base = [0; 1024];
        let Ok((base, _)) = Url::new(b"http://example.com/", &mut backing_base) else {
            unreachable!()
        };

        // The joined URL is parsed into the url buffer, which is resized on demand: if the arena
        // can no longer expand, the request is rejected.
        self.buffer_url
            .try_reserve_exact(URL_CAPACITY)
            .map_err(|_| Status::ContentTooLarge)?;
        self.buffer_url.resize(URL_CAPACITY, 0);

        let (target, errs) = match base.join(&self.buffer_request[target_range], self.buffer_url) {
            Ok(url) => url,
            Err(err) => {
                tracing::error!(%err);
                return Err(Status::BadRequest);
            },
        };

        if !errs.is_empty() {
            for err in errs.iter() {
                tracing::trace!(%err);
            }
            return Err(Status::BadRequest);
        }

        Ok(RequestInfo {
            method: &self.buffer_request[method_range],
            target,
        })
    }
}

impl<R> std::fmt::Debug for Request<'_, '_, '_, R>
where
    R: std::io::Read,
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Request")
            .field("buffer_request", &self.buffer_request)
            .field("buffer_url", &self.buffer_url)
            .finish()
    }
}

/// Zero-copy [`Request`] fields.
pub struct RequestInfo<'buf> {
    /// See [RFC9112], method.
    ///
    /// > _"The method token indicates the request method to be performed on the target resource.
    /// > The request method is case-sensitive."_
    /// >
    /// > ```text
    /// > method         = token
    /// > ```
    /// >
    /// > _"The request methods defined by this specification can be found in [Section 9] of
    /// > [\[HTTP\]], along with information regarding the HTTP method registry and considerations for
    /// > defining new methods."_
    ///
    /// [RFC9112]: https://datatracker.ietf.org/doc/html/rfc9112#name-method
    /// [Section 9]: https://www.rfc-editor.org/rfc/rfc9110#section-9
    /// [\[HTTP\]]: https://datatracker.ietf.org/doc/html/rfc9110
    pub method: &'buf [u8],

    /// See [RFC9112], request target.
    ///
    /// > _"The request-target identifies the target resource upon which to apply the request. The
    /// > client derives a request-target from its desired target URI. There are four distinct
    /// > formats for the request-target, depending on both the method being requested and whether
    /// > the request is to a proxy."_
    /// >
    /// > ```text
    /// > request-target = origin-form
    /// >                  / absolute-form
    /// >                  / authority-form
    /// >                  / asterisk-form
    /// > ```
    /// >
    /// > _"No whitespace is allowed in the request-target. Unfortunately, some user agents fail to
    /// > properly encode or exclude whitespace found in hypertext references, resulting in those
    /// > disallowed characters being sent as the request-target in a malformed request-line."_
    /// >
    /// > _"Recipients of an invalid request-line **SHOULD** respond with either a [`400`]
    /// > (Bad Request) error or a 301 (Moved Permanently) redirect with the request-target properly
    /// > encoded. A recipient **SHOULD NOT** attempt to autocorrect and then process the request
    /// > without a redirect, since the invalid request-line might be deliberately crafted to bypass
    /// > security filters along the request chain."_
    /// >
    /// > _"A server **MUST** respond with a [`400`] (Bad Request) status code to any HTTP/1.1
    /// > request message that lacks a Host header field and to any request message that contains
    /// > more than one Host header field line or a Host header field with an invalid field value."_
    ///
    /// [RFC9112]: https://datatracker.ietf.org/doc/html/rfc9112#section-3.2
    /// [`400`]: Status::BadRequest
    pub target: Url<'buf>,
}

impl std::fmt::Debug for RequestInfo<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RequestInfo")
            .field(
                "method",
                &std::str::from_utf8(self.method).unwrap_or_default(),
            )
            .field("target", &self.target)
            .finish()
    }
}
