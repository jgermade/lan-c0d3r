//! Access control over HTTP (STACK.md, security invariants 2 to 5): first-run
//! setup, signing in, devices, the lockout, and replacing the secret.

mod common;

use common::{TestApp, anonymous_client, read_json, start, start_unenrolled};
use lan_c0d3r::auth::{COOKIE, SETUP_COOKIE};
use lan_c0d3r::totp;
use reqwest::{Method, Response, StatusCode, header};
use serde_json::{Value, json};

/// The `Set-Cookie` values of a response.
fn set_cookies(response: &Response) -> Vec<String> {
    response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .map(|value| value.to_str().unwrap().to_string())
        .collect()
}

/// The value a `Set-Cookie` gives cookie `name`.
fn cookie_value(set_cookies: &[String], name: &str) -> Option<String> {
    set_cookies.iter().find_map(|cookie| {
        let value = cookie
            .split(';')
            .next()?
            .strip_prefix(name)?
            .strip_prefix('=')?;
        Some(value.to_string())
    })
}

/// A same-origin request carrying `cookies` (`name=value; ...`).
async fn send(
    app: &TestApp,
    method: Method,
    path: &str,
    cookies: &str,
    body: Option<Value>,
) -> Response {
    let mut request = anonymous_client()
        .request(method, app.url(path))
        .header(header::ORIGIN, app.origin());
    if !cookies.is_empty() {
        request = request.header(header::COOKIE, cookies);
    }
    if let Some(body) = body {
        request = request
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.to_string());
    }
    request.send().await.unwrap()
}

async fn json_of(response: Response) -> (StatusCode, Value) {
    let status = response.status();
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    let text = response.text().await.unwrap();
    let body = if text.is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&text).unwrap()
    };
    (status, body)
}

async fn call(
    app: &TestApp,
    method: Method,
    path: &str,
    cookies: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    json_of(send(app, method, path, cookies, body).await).await
}

fn device_cookie(value: &str) -> String {
    format!("{COOKIE}={value}")
}

/// A six-digit code that is not `right`.
fn wrong(right: &str) -> &'static str {
    if right == "000000" {
        "111111"
    } else {
        "000000"
    }
}

#[tokio::test]
async fn first_run_serves_only_setup_to_the_link_holder() {
    let app = start_unenrolled().await;

    let (status, state) = call(&app, Method::GET, "/api/auth", "", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(state["state"], "setup");
    assert_eq!(state["enrolling"], false);
    assert_eq!(state["via"], "lan");
    assert_eq!(state["totp_required"], true);
    let server_time = state["server_time"].as_i64().unwrap();
    assert!((server_time - lan_c0d3r::db::unix_now()).abs() < 5);

    // Nothing else is served, but the page itself is.
    let (status, body) = call(&app, Method::GET, "/api/machines", "", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], "setup_required");
    let page = anonymous_client().get(app.url("/")).send().await.unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    let (status, _) = call(&app, Method::GET, "/api/health", "", None).await;
    assert_eq!(status, StatusCode::OK);

    // Only the link's token opens setup, and only once.
    let token = app.auth.new_setup_token().await.unwrap();
    for bad in ["", "abc", &"0".repeat(64), &format!("{token}0")] {
        let (status, body) = call(
            &app,
            Method::POST,
            "/api/auth/setup/claim",
            "",
            Some(json!({ "token": bad })),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{bad}");
        assert_eq!(body["code"], "bad_setup_link");
    }
    let refused = anonymous_client()
        .post(app.url("/api/auth/setup/claim"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(json!({ "token": token }).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::FORBIDDEN, "no Origin");

    let claimed = send(
        &app,
        Method::POST,
        "/api/auth/setup/claim",
        "",
        Some(json!({ "token": token })),
    )
    .await;
    let cookies = set_cookies(&claimed);
    let (status, enrollment) = json_of(claimed).await;
    assert_eq!(status, StatusCode::OK, "{enrollment}");
    assert_eq!(cookies.len(), 1);
    assert!(
        cookies[0].ends_with("; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age=3600"),
        "{}",
        cookies[0]
    );
    let session = cookie_value(&cookies, SETUP_COOKIE).unwrap();
    let setup_cookie = format!("{SETUP_COOKIE}={session}");
    let secret_text = enrollment["secret"].as_str().unwrap();
    assert_eq!(secret_text.len(), 32);
    assert!(
        enrollment["uri"]
            .as_str()
            .unwrap()
            .starts_with("otpauth://totp/lan-c0d3r:test-gw?secret="),
        "{enrollment}"
    );
    assert!(
        enrollment["uri"]
            .as_str()
            .unwrap()
            .ends_with("&image=https%3A%2F%2Fjgermade.github.io%2Flan-c0d3r%2Flogo.png")
    );
    let (status, body) = call(
        &app,
        Method::POST,
        "/api/auth/setup/claim",
        "",
        Some(json!({ "token": token })),
    )
    .await;
    assert_eq!(
        (status, body["code"].clone()),
        (StatusCode::FORBIDDEN, json!("bad_setup_link"))
    );

    // The browser that claimed it sees its enrollment; no other does.
    let (_, state) = call(&app, Method::GET, "/api/auth", &setup_cookie, None).await;
    assert_eq!(state["enrolling"], true);
    let (status, again) = call(&app, Method::GET, "/api/auth/setup", &setup_cookie, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(again["secret"], enrollment["secret"]);
    let (status, body) = call(&app, Method::GET, "/api/auth/setup", "", None).await;
    assert_eq!(
        (status, body["code"].clone()),
        (StatusCode::CONFLICT, json!("no_enrollment"))
    );
    let qr = send(
        &app,
        Method::GET,
        "/api/auth/setup/qr.svg",
        &setup_cookie,
        None,
    )
    .await;
    assert_eq!(qr.status(), StatusCode::OK);
    assert_eq!(qr.headers()[header::CONTENT_TYPE], "image/svg+xml");
    assert_eq!(qr.headers()[header::CACHE_CONTROL], "no-store");
    assert!(
        qr.headers()[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap()
            .starts_with("default-src 'none'")
    );
    assert!(qr.text().await.unwrap() == totp::qr_svg(enrollment["uri"].as_str().unwrap()));

    // A code from the new secret ends setup and makes the first device.
    let secret = app.auth.setup_enrollment(&session).await.unwrap().secret;
    assert_eq!(totp::base32(&secret), secret_text);
    let code = totp::code(&secret, totp::step_at(app.auth.now()));
    let (status, body) = call(
        &app,
        Method::POST,
        "/api/auth/setup/confirm",
        &setup_cookie,
        Some(json!({ "code": wrong(&code), "device": "phone" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["code"], "wrong_code");
    assert_eq!(body["field"], "code");
    let (status, body) = call(
        &app,
        Method::POST,
        "/api/auth/setup/confirm",
        &setup_cookie,
        Some(json!({ "code": code, "device": "a\nb" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["field"], "device");
    let confirmed = send(
        &app,
        Method::POST,
        "/api/auth/setup/confirm",
        &setup_cookie,
        Some(json!({ "code": code, "device": "Safari on iPhone" })),
    )
    .await;
    let cookies = set_cookies(&confirmed);
    let (status, body) = json_of(confirmed).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["device"]["name"], "Safari on iPhone");
    assert_eq!(body["device"]["via"], "lan");
    let device = cookie_value(&cookies, COOKIE).unwrap();
    assert!(cookies.iter().any(|cookie| cookie.starts_with(COOKIE)
        && cookie.ends_with("; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age=34560000")));
    assert_eq!(
        cookie_value(&cookies, SETUP_COOKIE).as_deref(),
        Some(""),
        "cleared"
    );

    let (status, _) = call(
        &app,
        Method::GET,
        "/api/machines",
        &device_cookie(&device),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (_, state) = call(
        &app,
        Method::GET,
        "/api/auth",
        &device_cookie(&device),
        None,
    )
    .await;
    assert_eq!(state["state"], "signed_in");
    assert_eq!(state["device"]["name"], "Safari on iPhone");

    // Setup is over: neither the old session nor a new link works.
    let (status, body) = call(&app, Method::GET, "/api/auth/setup", &setup_cookie, None).await;
    assert_eq!(
        (status, body["code"].clone()),
        (StatusCode::CONFLICT, json!("already_set_up"))
    );
    assert!(app.auth.new_setup_token().await.is_err());
}

#[tokio::test]
async fn the_api_needs_a_device_and_a_fresh_code_signs_one_in() {
    let app = start().await;
    let (_, state) = call(&app, Method::GET, "/api/auth", "", None).await;
    assert_eq!(state["state"], "sign_in");
    assert_eq!(state["device"], Value::Null);

    // No cookie, or a made-up one: refused, WebSocket upgrades included.
    let own = app.cookie.clone().unwrap();
    let (id, rest) = own.split_once('.').unwrap();
    let forged = format!("{}.{rest}", id.parse::<i64>().unwrap() + 1);
    for cookies in [
        String::new(),
        device_cookie(&forged),
        device_cookie("1.2.3"),
    ] {
        for (method, path) in [
            (Method::GET, "/api/host"),
            (Method::GET, "/api/updates"),
            (Method::PUT, "/api/updates"),
            (Method::POST, "/api/updates/check"),
            (Method::POST, "/api/updates/install"),
            (Method::GET, "/api/machines"),
            (Method::GET, "/api/devices"),
            (Method::POST, "/api/machines"),
            (Method::GET, "/api/profiles"),
        ] {
            let (status, body) = call(&app, method.clone(), path, &cookies, None).await;
            assert_eq!(
                status,
                StatusCode::UNAUTHORIZED,
                "{method} {path} {cookies}"
            );
            assert_eq!(body["code"], "signed_out");
        }
    }
    let upgrade = anonymous_client()
        .get(app.url("/api/machines/1/sessions/main/attach?cols=80&rows=24"))
        .header(header::ORIGIN, app.origin())
        .header(header::CONNECTION, "upgrade")
        .header(header::UPGRADE, "websocket")
        .header(header::SEC_WEBSOCKET_VERSION, "13")
        .header(header::SEC_WEBSOCKET_KEY, "dGhlIHNhbXBsZSBub25jZQ==")
        .send()
        .await
        .unwrap();
    assert_eq!(upgrade.status(), StatusCode::UNAUTHORIZED);

    // Replay the exact setup code, not the current step: the wall clock can
    // cross a 30-second boundary during the preceding HTTP requests.
    let used = app.setup_code.clone().expect("signed-in fixture");
    let app_ref = &app;
    let sign_in = |code: String| async move {
        send(
            app_ref,
            Method::POST,
            "/api/auth/sign-in",
            "",
            Some(json!({ "code": code, "device": "laptop" })),
        )
        .await
    };
    let (status, body) = json_of(sign_in(used).await).await;
    assert_eq!(
        (status, body["code"].clone()),
        (StatusCode::UNPROCESSABLE_ENTITY, json!("wrong_code"))
    );
    let code = app.fresh_code();
    let signed_in = sign_in(code.clone()).await;
    let laptop = cookie_value(&set_cookies(&signed_in), COOKIE).unwrap();
    let (status, body) = json_of(signed_in).await;
    assert_eq!(status, StatusCode::OK);
    let laptop_id = body["device"]["id"].as_i64().unwrap();
    let (status, _) = json_of(sign_in(code).await).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "replayed");

    // Both devices are listed, each sees which is its own.
    let (status, list) = call(
        &app,
        Method::GET,
        "/api/devices",
        &device_cookie(&laptop),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list["devices"].as_array().unwrap().len(), 2);
    assert_eq!(list["current"], laptop_id);

    // Revoking takes a fresh code, and ends the device at once.
    let revoke = format!("/api/devices/{laptop_id}/revoke");
    let tests_cookie = app.cookie_header();
    let (status, _) = call(&app, Method::POST, &revoke, &tests_cookie, Some(json!({}))).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "no code");
    let next = app.fresh_code();
    let (status, body) = call(
        &app,
        Method::POST,
        &revoke,
        &tests_cookie,
        Some(json!({ "code": wrong(&next) })),
    )
    .await;
    assert_eq!(
        (status, body["code"].clone()),
        (StatusCode::UNPROCESSABLE_ENTITY, json!("wrong_code"))
    );
    let (status, _) = call(
        &app,
        Method::POST,
        &revoke,
        &tests_cookie,
        Some(json!({ "code": next })),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = call(
        &app,
        Method::GET,
        "/api/machines",
        &device_cookie(&laptop),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let code = app.fresh_code();
    let (status, _) = call(
        &app,
        Method::POST,
        &revoke,
        &tests_cookie,
        Some(json!({ "code": code })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Signing out needs no code, and clears the cookie.
    let signed_out = send(
        &app,
        Method::POST,
        "/api/auth/sign-out",
        &tests_cookie,
        None,
    )
    .await;
    assert_eq!(signed_out.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        cookie_value(&set_cookies(&signed_out), COOKIE).as_deref(),
        Some("")
    );
    let (status, _) = call(&app, Method::GET, "/api/machines", &tests_cookie, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn signed_in_device_can_read_host_overview() {
    let app = start().await;
    let (status, host) = app.json(Method::GET, "/api/host", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(host["os"].is_string());
    assert!(host["interfaces"].is_array());
    if let Some(percent) = host["cpu"].as_f64() {
        assert!((0.0..=100.0).contains(&percent));
    }
}

#[tokio::test]
async fn wrong_codes_lock_every_caller_out() {
    let app = start().await;
    let right = app.fresh_code();
    let app_ref = &app;
    let attempt = |code: String| async move {
        call(
            app_ref,
            Method::POST,
            "/api/auth/sign-in",
            "",
            Some(json!({ "code": code, "device": "guess" })),
        )
        .await
    };
    for _ in 0..totp::FREE_FAILURES {
        let (status, body) = attempt(wrong(&right).into()).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body["locked_until"], Value::Null);
    }
    let (status, body) = attempt(wrong(&right).into()).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let until = body["locked_until"].as_i64().unwrap();
    assert_eq!(until, app.auth.now() + totp::FIRST_LOCKOUT_SECONDS);

    // The right code waits too, and so do fresh codes for changes.
    let (status, body) = attempt(right).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(body["code"], "locked_out");
    assert_eq!(body["locked_until"], until);
    let (status, _) = app
        .json(
            Method::POST,
            "/api/devices/1/revoke",
            Some(json!({ "code": app.code_now() })),
        )
        .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    let (_, state) = call(&app, Method::GET, "/api/auth", "", None).await;
    assert_eq!(state["locked_until"], until);

    app.auth.clock().advance(totp::FIRST_LOCKOUT_SECONDS);
    let (status, _) = attempt(app.code_now()).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn replacing_the_secret_takes_a_code_from_each() {
    let app = start().await;
    let (status, body) = app
        .json(
            Method::POST,
            "/api/totp/replace",
            Some(json!({ "code": "123456" })),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    let (status, body) = app.json(Method::GET, "/api/totp/replace", None).await;
    assert_eq!(
        (status, body["code"].clone()),
        (StatusCode::CONFLICT, json!("no_enrollment"))
    );

    let (status, enrollment) = app
        .json(
            Method::POST,
            "/api/totp/replace",
            Some(json!({ "code": app.fresh_code() })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{enrollment}");
    let (_, again) = app.json(Method::GET, "/api/totp/replace", None).await;
    assert_eq!(again["secret"], enrollment["secret"]);
    assert!(
        enrollment["uri"]
            .as_str()
            .unwrap()
            .ends_with("&image=https%3A%2F%2Fjgermade.github.io%2Flan-c0d3r%2Flogo.png")
    );
    let qr = app.get("/api/totp/replace/qr.svg").send().await.unwrap();
    assert_eq!(qr.headers()[header::CONTENT_TYPE], "image/svg+xml");
    assert!(qr.text().await.unwrap() == totp::qr_svg(enrollment["uri"].as_str().unwrap()));

    // Another device does not see it.
    let other = app
        .auth
        .sign_in(&app.fresh_code(), "other", lan_c0d3r::auth::Via::Lan)
        .await
        .unwrap();
    let (status, _) = call(
        &app,
        Method::GET,
        "/api/totp/replace",
        &device_cookie(&other.cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    let device = app
        .auth
        .device(app.cookie.as_ref().unwrap())
        .await
        .unwrap()
        .unwrap();
    let new = app.auth.replace_enrollment(device.id).await.unwrap().secret;
    assert_eq!(totp::base32(&new), enrollment["secret"]);
    let old = app.code_now();
    let (status, _) = app
        .json(
            Method::POST,
            "/api/totp/replace/confirm",
            Some(json!({ "code": old })),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "a code from the old secret"
    );
    let (status, _) = app
        .json(
            Method::POST,
            "/api/totp/replace/confirm",
            Some(json!({ "code": totp::code(&new, totp::step_at(app.auth.now())) })),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // Now only the new secret signs in; devices stay.
    app.auth.clock().advance(totp::STEP_SECONDS);
    let old = app.code_now();
    let new_code = totp::code(&new, totp::step_at(app.auth.now()));
    let (status, _) = read_json(
        app.request(Method::POST, "/api/auth/sign-in")
            .header(header::CONTENT_TYPE, "application/json")
            .body(json!({ "code": old, "device": "x" }).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let (status, _) = app
        .json(
            Method::POST,
            "/api/auth/sign-in",
            Some(json!({ "code": new_code, "device": "x" })),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(
        &app,
        Method::GET,
        "/api/machines",
        &device_cookie(&other.cookie),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn a_reset_signs_everyone_out() {
    let app = start().await;
    let (status, _) = app.json(Method::GET, "/api/machines", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(app.auth.reset().await.unwrap(), 1);
    let (status, body) = app.json(Method::GET, "/api/machines", None).await;
    assert_eq!(
        (status, body["code"].clone()),
        (StatusCode::UNAUTHORIZED, json!("setup_required"))
    );
    let (_, state) = app.json(Method::GET, "/api/auth", None).await;
    assert_eq!(state["state"], "setup");
}

#[tokio::test]
async fn updates_are_opt_in_and_cannot_install_an_arbitrary_release() {
    let app = start().await;
    let (status, initial) = app.json(Method::GET, "/api/updates", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(initial["settings"]["automatic"], false);
    assert!(initial["release"].is_null());
    let settings = json!({"automatic":false,"prerelease":true});
    let (status, _) = app
        .json(Method::PUT, "/api/updates", Some(settings.clone()))
        .await;
    assert_eq!(status, StatusCode::OK);
    let (_, saved) = app.json(Method::GET, "/api/updates", None).await;
    assert_eq!(saved["settings"], settings);
    let (status, _) = app
        .json(
            Method::POST,
            "/api/updates/install",
            Some(json!({"version":"9.9.9","code":"123456"})),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn installing_windows_helper_requires_auth_and_a_detected_windows_target() {
    let app = start().await;
    let (status, body) = app
        .json(
            Method::POST,
            "/api/machines",
            Some(json!({
                "name": "new-pc", "host": "192.0.2.1", "ssh_user": "coder", "power_method": "none"
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let id = body["id"].as_i64().unwrap();
    let path = format!("/api/machines/{id}/ssh/install-windows-helper");
    let unauthenticated = send(&app, Method::POST, &path, "", None).await;
    assert_eq!(unauthenticated.status(), StatusCode::UNAUTHORIZED);
    let (status, response) = app.json(Method::POST, &path, None).await;
    assert!(status.is_client_error(), "{response}");
    assert!(
        response["error"]
            .as_str()
            .unwrap()
            .contains("detect the Windows machine"),
        "{response}"
    );
}

#[tokio::test]
async fn ci_runner_requires_auth_and_rejects_untrusted_or_unverified_targets() {
    let app = start().await;
    let (status, machine) = app
        .json(
            Method::POST,
            "/api/machines",
            Some(json!({
                "name": "ci-test", "host": "192.0.2.1", "ssh_user": "runner", "power_method": "none"
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(machine["ci_runner"]["state"], "disabled");
    let path = format!("/api/machines/{}/ci", machine["id"]);
    for scope in [
        json!({"kind":"repository","owner":"example","repository":"private"}),
        json!({"kind":"gitlab_project","project_id":42}),
        json!({"kind":"gitea_repository","instance":"https://git.example.test","owner":"example","repository":"private"}),
        json!({"kind":"forgejo_repository","instance":"https://git.example.test","owner":"example","repository":"private"}),
    ] {
        let body = json!({"config":{"scope":scope,"mode":"container","labels":[],"docker_context":"default"},"token":"fake_test_token_only","code":"123456","trusted_workflows":true});
        let response = send(&app, Method::POST, &path, "", Some(body.clone())).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let mut untrusted = body.clone();
        untrusted["trusted_workflows"] = json!(false);
        let (status, error) = app.json(Method::POST, &path, Some(untrusted)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(!error.to_string().contains("fake_test_token_only"));
        let (status, error) = app.json(Method::POST, &path, Some(body)).await;
        assert_eq!(status, StatusCode::CONFLICT); // SSH is not verified: no external request.
        assert!(!error.to_string().contains("fake_test_token_only"));
    }
    let (status, view) = app.json(Method::GET, &path, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(view["state"], "disabled");
    assert!(view.get("token").is_none());
}

#[tokio::test]
async fn integration_management_and_callback_require_a_signed_in_device() {
    let app = start().await;
    for (method, path, data) in [
        (Method::GET, "/api/integrations", None),
        (
            Method::POST,
            "/api/integrations/start",
            Some(json!({"provider":"github","code":"123456"})),
        ),
        (
            Method::POST,
            "/api/integrations/finish",
            Some(json!({"state":"fake","code":"fake"})),
        ),
        (
            Method::POST,
            "/api/integrations/forgejo/complete",
            Some(json!({"audience":"fake","code":"123456"})),
        ),
    ] {
        let result = send(&app, method, path, "", data).await;
        assert_eq!(result.status(), StatusCode::UNAUTHORIZED);
    }
    let (status, views) = app.json(Method::GET, "/api/integrations", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(views.as_array().unwrap().len(), 4);
    assert!(!views.to_string().contains("private_key"));
    let (status, error) = app
        .json(
            Method::POST,
            "/api/integrations/finish",
            Some(json!({"state":"not-valid","code":"not-valid"})),
        )
        .await;
    assert!(status.is_client_error());
    assert!(!error.to_string().contains("not-valid"));
    // These are public read-only metadata, not authenticated token-issuance endpoints.
    let result = send(
        &app,
        Method::GET,
        "/api/integrations/forgejo/.well-known/jwks.json",
        "",
        None,
    )
    .await;
    assert_ne!(result.status(), StatusCode::UNAUTHORIZED);
    assert!(result.status().is_client_error()); // no issuer configured
}
