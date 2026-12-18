//! The machine registry and Wake-on-LAN through the HTTP API.

mod common;

use common::start;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

fn mini() -> Value {
    json!({ "name": "mac-mini-1", "host": "192.168.1.20", "ssh_user": "coder" })
}

#[tokio::test]
async fn create_read_update_delete() {
    let app = start().await;

    let (status, created) = app.json(Method::POST, "/api/machines", Some(mini())).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_i64().unwrap();
    assert_eq!(created["name"], "mac-mini-1");
    assert_eq!(created["ssh_port"], 22);
    assert_eq!(created["power_method"], "wol");
    assert_eq!(created["mac"], Value::Null);
    assert_eq!(created["status"]["state"], "unknown");
    assert_eq!(created["status"]["waking"], false);

    let (status, listed) = app.json(Method::GET, "/api/machines", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed, json!([created]));

    let path = format!("/api/machines/{id}");
    let update = json!({
        "name": "mac-mini-1",
        "host": "Mini.Local",
        "ssh_user": "coder",
        "ssh_port": 2222,
        "mac": "AA-BB-CC-00-11-22",
        "wol_target": "192.168.1.255",
        "wol_port": 7
    });
    let (status, updated) = app.json(Method::PUT, &path, Some(update)).await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["id"], id);
    assert_eq!(updated["host"], "mini.local");
    assert_eq!(updated["mac"], "aa:bb:cc:00:11:22");
    assert_eq!(updated["wol_target"], "192.168.1.255");
    assert_eq!(updated["wol_port"], 7);
    assert_eq!(updated["ssh_port"], 2222);

    let (status, fetched) = app.json(Method::GET, &path, None).await;
    assert_eq!((status, &fetched), (StatusCode::OK, &updated));

    let (status, body) = app.json(Method::DELETE, &path, None).await;
    assert_eq!((status, body), (StatusCode::NO_CONTENT, Value::Null));
    for method in [Method::GET, Method::DELETE] {
        let (status, body) = app.json(method, &path, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body["error"], "not found");
    }
    let (status, _) = app.json(Method::PUT, &path, Some(mini())).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn errors_name_their_field() {
    let app = start().await;
    let cases = [
        (json!({ "host": "10.0.0.1", "ssh_user": "coder" }), "name"),
        (
            json!({ "name": "Bad Name", "host": "10.0.0.1", "ssh_user": "coder" }),
            "name",
        ),
        (
            json!({ "name": "a", "host": "-oProxyCommand=x", "ssh_user": "coder" }),
            "host",
        ),
        (
            json!({ "name": "a", "host": "10.0.0.1", "ssh_user": "x;id" }),
            "ssh_user",
        ),
        (
            json!({ "name": "a", "host": "10.0.0.1", "ssh_user": "c", "mac": "nope" }),
            "mac",
        ),
        (
            json!({ "name": "a", "host": "10.0.0.1", "ssh_user": "c", "ssh_port": 0 }),
            "ssh_port",
        ),
    ];
    for (body, field) in cases {
        let (status, error) = app
            .json(Method::POST, "/api/machines", Some(body.clone()))
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(error["field"], field, "{body}: {error}");
        assert!(error["error"].as_str().unwrap().len() > 5);
    }

    app.json(Method::POST, "/api/machines", Some(mini())).await;
    let (status, error) = app.json(Method::POST, "/api/machines", Some(mini())).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error["field"], "name");
}

#[tokio::test]
async fn malformed_requests_get_json_errors() {
    let app = start().await;

    let (status, error) = common::read_json(
        app.request(Method::POST, "/api/machines")
            .header("content-type", "application/json")
            .body("{not json"),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(error["error"].is_string());

    let mut unknown_field = mini();
    unknown_field["id"] = json!(7);
    let (status, error) = app
        .json(Method::POST, "/api/machines", Some(unknown_field))
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        error["error"].as_str().unwrap().contains("unknown field"),
        "{error}"
    );

    let (status, _) =
        common::read_json(app.request(Method::POST, "/api/machines").body("{}")).await;
    assert_eq!(
        status,
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
        "no JSON content type"
    );

    let (status, _) = app.json(Method::GET, "/api/machines/abc", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn wake_sends_magic_packets() {
    let app = start().await;
    let mut machine = mini();
    machine["mac"] = json!("00:1b:63:84:45:e6");
    machine["wol_target"] = json!("10.9.9.255");
    machine["wol_port"] = json!(7);
    let (_, created) = app.json(Method::POST, "/api/machines", Some(machine)).await;
    let id = created["id"].as_i64().unwrap();

    let (status, report) = app
        .json(Method::POST, &format!("/api/machines/{id}/wake"), None)
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{report}");
    assert_eq!(
        report["sent_to"],
        json!(["10.9.9.255:7", "255.255.255.255:7"])
    );
    assert_eq!(report["failed"], json!([]));

    let sent = app.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 2);
    let mut expected = vec![0xff; 6];
    for _ in 0..16 {
        expected.extend_from_slice(&[0x00, 0x1b, 0x63, 0x84, 0x45, 0xe6]);
    }
    assert!(sent.iter().all(|(packet, _)| *packet == expected));

    let (_, fetched) = app
        .json(Method::GET, &format!("/api/machines/{id}"), None)
        .await;
    assert_eq!(fetched["status"]["waking"], true);
}

#[tokio::test]
async fn wake_needs_a_mac_and_a_power_method() {
    let app = start().await;
    let (_, created) = app.json(Method::POST, "/api/machines", Some(mini())).await;
    let id = created["id"].as_i64().unwrap();
    let (status, error) = app
        .json(Method::POST, &format!("/api/machines/{id}/wake"), None)
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error["field"], "mac");

    let mut manual = mini();
    manual["name"] = json!("manual");
    manual["mac"] = json!("00:1b:63:84:45:e6");
    manual["power_method"] = json!("none");
    let (_, created) = app.json(Method::POST, "/api/machines", Some(manual)).await;
    let id = created["id"].as_i64().unwrap();
    let (status, error) = app
        .json(Method::POST, &format!("/api/machines/{id}/wake"), None)
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error["field"], "power_method");

    assert!(app.sent.lock().unwrap().is_empty());
    let (status, _) = app.json(Method::POST, "/api/machines/999/wake", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn check_probes_the_ssh_port() {
    let app = start().await;
    // An SSH-looking server on a free loopback port.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        use tokio::io::AsyncWriteExt;
        let (mut stream, _) = listener.accept().await.unwrap();
        stream.write_all(b"SSH-2.0-OpenSSH_9.9\r\n").await.unwrap();
    });
    let machine =
        json!({ "name": "local", "host": "127.0.0.1", "ssh_user": "coder", "ssh_port": port });
    let (_, created) = app.json(Method::POST, "/api/machines", Some(machine)).await;
    let id = created["id"].as_i64().unwrap();

    let (status, checked) = app
        .json(Method::POST, &format!("/api/machines/{id}/check"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{checked}");
    assert_eq!(checked["status"]["state"], "online", "{checked}");
    assert_eq!(checked["status"]["ssh_banner"], "SSH-2.0-OpenSSH_9.9");
    assert_eq!(checked["status"]["address"], "127.0.0.1");

    let (_, listed) = app.json(Method::GET, "/api/machines", None).await;
    assert_eq!(listed[0]["status"]["state"], "online", "statuses are kept");
}
