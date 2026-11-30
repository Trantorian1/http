//! HTTP/1.1 zero-copy header parsing implementation based off [RFC9110].
//!
//! [RFC9110]: https://www.rfc-editor.org/rfc/rfc9110.html#name-field-values

#![cfg_attr(feature = "nightly", feature(allocator_api))]

mod bytestr;
mod error;
mod line;
mod sanitize;

pub mod constants;
pub mod de;

pub use error::*;

pub mod prelude {
    //! A “prelude” for crates using the `http_headers` crate.
    //!
    //! This prelude is similar to the standard library’s prelude in that you’ll almost always want
    //! to import its entire contents, but unlike the standard library’s prelude you’ll have to do
    //! so manually:
    //!
    //! ```rust
    //! use http_headers::prelude::*;
    //! ```
    //!
    //! The prelude may grow over time as additional items see ubiquitous use.

    pub use super::error::*;
}
