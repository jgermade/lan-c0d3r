//! Remote screen (noVNC) WebSocket <-> SSH `direct-tcpip` bridge tests.

mod common;

use std::net::TcpStream;
use std::time::Duration;

use common::enroll::ready_machine;
use common::sshd::TestSshd;
use common::{TestApp, start};
use reqwest::{Method, StatusCode};
use tokio::task::block_in_place;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::handshake::HandshakeError;
use tokio_tungstenite::tungstenite::http::{HeaderValue, header};
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::{self, Message, WebSocket};

const WAIT: Duration = Duration::from_secs(10);

fn connect(
    app: &TestApp,
    path: &str,
    origin: &str,
) -> Result<WebSocket<TcpStream>, tungstenite::Error> {
    let stream = TcpStream::connect(app.address).unwrap();
    stream.set_read_timeout(Some(WAIT)).unwrap();
    let mut request = format!("ws://{}{path}", app.address)
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert(header::ORIGIN, HeaderValue::from_str(origin).unwrap());
    request.headers_mut().insert(
        header::SEC_WEBSOCKET_PROTOCOL,
        HeaderValue::from_static("binary"),
    );
    if app.cookie.is_some() {
        request.headers_mut().insert(
            header::COOKIE,
            HeaderValue::from_str(&app.cookie_header()).unwrap(),
        );
    }
    match tungstenite::client(request, stream) {
        Ok((socket, _)) => Ok(socket),
        Err(HandshakeError::Failure(error)) => Err(error),
        Err(HandshakeError::Interrupted(_)) => unreachable!("blocking socket"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn screen_bridges_binary_rfb_over_direct_tcpip() {
    let app = start().await;
    let sshd = TestSshd::start("screen-bridge").await;
    let id = ready_machine(&app, &sshd).await;
    let path = format!("/api/machines/{id}/screen");

    // Unknown machine returns 404.
    let (status, _) = app
        .json(Method::GET, "/api/machines/999/screen", None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Foreign Origin is rejected.
    let err = block_in_place(|| connect(&app, &path, "http://evil.example")).unwrap_err();
    assert!(err.to_string().contains("403"), "{err}");

    // Valid upgrade receives the RFB banner and echoes binary bytes.
    let origin = format!("http://{}", app.address);
    block_in_place(|| {
        let mut ws = connect(&app, &path, &origin).unwrap();
        let banner = ws.read().unwrap();
        assert_eq!(banner, Message::Binary(b"RFB 003.008\n".to_vec().into()));

        ws.send(Message::Binary(b"RFB 003.008\n".to_vec().into()))
            .unwrap();
        let echoed = ws.read().unwrap();
        assert_eq!(echoed, Message::Binary(b"RFB 003.008\n".to_vec().into()));

        // Text messages are rejected with close code Policy (1008).
        ws.send(Message::Text("not-rfb".into())).unwrap();
        loop {
            match ws.read().unwrap() {
                Message::Close(Some(frame)) => {
                    assert_eq!(frame.code, CloseCode::Policy);
                    break;
                }
                Message::Ping(p) => ws.send(Message::Pong(p)).unwrap(),
                other => panic!("expected close frame, got {other:?}"),
            }
        }
    });

    sshd.stop().await;
}
