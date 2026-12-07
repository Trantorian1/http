#![allow(missing_docs)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use http_1::prelude::*;
use http_primitives::*;
use macro_util::prelude::*;

#[test]
fn get_origin_200_ok() {
    let mut stream_backing = [0; 1024];
    let mut stream = ByteStream::new(&mut stream_backing);

    let mut client = Client::new(16 * KB).unwrap();

    client
        .request(&mut stream)
        .get()
        .target(b"/")
        .send()
        .expect("send should not fail");

    let mut server = Server::new(32 * KB).unwrap();

    server.process(&mut stream).respond(|request, response| {
        assert_utf8_eq!(request.method, methods::GET);
        assert_utf8_eq!(request.target.path(), b"/");

        response
            .with_status_code(Status::Ok)
            .send()
            .expect("send should not fail");

        Ok(())
    });

    let response = client
        .response(&mut stream)
        .process()
        .expect("Response should not fail parsing");

    assert_utf8_eq!(response.protocol(), PROTOCOL);
    assert_utf8_eq!(response.status(), Status::Ok.code());
}

#[test]
fn server_reclaims_arena_across_requests() {
    // A small arena exhausts almost immediately if any request leaks: the `respond` assertion
    // fails on the very first offending cycle instead of leaking silently.
    let mut client = Client::new(16 * KB).unwrap();
    let mut server = Server::new(32 * KB).unwrap();

    for _ in 0..100 {
        let mut stream_backing = [0; 128];
        let mut stream = ByteStream::new(&mut stream_backing);

        client
            .request(&mut stream)
            .get()
            .target(b"/")
            .send()
            .expect("send should not fail");

        server.process(&mut stream).respond(|request, response| {
            assert_utf8_eq!(request.method, methods::GET);
            assert_utf8_eq!(request.target.path(), b"/");

            response
                .with_status_code(Status::Ok)
                .send()
                .expect("send should not fail");

            Ok(())
        });
    }
}
