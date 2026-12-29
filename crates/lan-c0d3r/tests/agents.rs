//! Agent profiles and agent sessions through the HTTP API. The sessions run
//! the real tmux behind a test SSH server; they are skipped where tmux is not
//! installed.

mod common;

use std::time::Duration;

use common::enroll::ready_machine;
use common::sshd::TestSshd;
use common::{TestApp, have_tmux, start};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

#[cfg(unix)]
#[tokio::test]
async fn codex_usage_reads_the_matching_reply_before_closing_stdin() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let app = start().await;
    let sshd = TestSshd::start("codex-quota").await;
    let bin = sshd.home.join(".local/bin");
    fs::create_dir_all(&bin).unwrap();
    for (name, script) in [
        ("tmux", "#!/bin/sh\necho 'tmux 3.4'\n"),
        (
            "codex",
            r#"#!/bin/sh
if [ "$1" = --version ]; then echo 'codex-cli 1.0'; exit; fi
[ "$1" = app-server ] || exit 1
read -r init && read -r ready && read -r request || exit 1
case "$request" in *account/rateLimits/read*) ;; *) exit 1 ;; esac
echo '{"id":1,"result":{}}'
echo '{"method":"notification"}'
echo '{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":29,"windowDurationMins":300}}}}'
cat >/dev/null
"#,
        ),
    ] {
        let path = bin.join(name);
        fs::write(&path, script).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let id = ready_machine(&app, &sshd).await;
    // Login PATH may put a system-wide CLI before the test user's bin directory.
    let mut caps = app.db.capabilities(id).await.unwrap().unwrap().capabilities;
    caps.tools.codex = Some(lan_c0d3r::detect::Tool {
        path: bin.join("codex").to_string_lossy().into_owned(),
        version: None,
    });
    app.db.store_capabilities(id, &caps).await.unwrap();
    let (status, body) = app
        .json(
            Method::GET,
            &format!("/api/machines/{id}/usage/codex"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["agent"], "codex");
    assert_eq!(body["groups"][0]["buckets"][0]["remaining_percent"], 71);
}

async fn profiles(app: &TestApp) -> Vec<Value> {
    let (status, body) = app.json(Method::GET, "/api/profiles", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body.as_array().unwrap().clone()
}

fn named<'a>(profiles: &'a [Value], name: &str) -> &'a Value {
    profiles
        .iter()
        .find(|profile| profile["name"] == name)
        .unwrap_or_else(|| panic!("no profile {name}"))
}

#[tokio::test]
async fn built_in_profiles_can_be_edited_and_reset_not_deleted() {
    let app = start().await;
    let all = profiles(&app).await;
    let claude = named(&all, "Claude Code");
    assert_eq!(claude["builtin"], "claude");
    assert_eq!(claude["program"], "claude");
    assert_eq!(
        claude["args"],
        json!(["--remote-control", "{session} on {machine}"])
    );
    assert_eq!(claude["keep_awake"], true);
    assert_eq!(
        named(&all, "Antigravity CLI")["args"],
        json!(["--remote-control"])
    );
    let codex = named(&all, "Codex CLI");
    assert_eq!(codex["builtin"], "codex");
    assert_eq!(codex["program"], "codex");
    assert_eq!(codex["args"], json!([]));
    let opencode = named(&all, "OpenCode");
    assert_eq!(opencode["builtin"], "opencode");
    assert_eq!(opencode["program"], "opencode");
    assert_eq!(opencode["args"], json!([]));
    assert_eq!(opencode["keep_awake"], true);
    let copilot = named(&all, "GitHub Copilot CLI");
    assert_eq!(copilot["builtin"], "copilot");
    assert_eq!(copilot["program"], "copilot");
    assert_eq!(copilot["args"], json!([]));
    assert_eq!(copilot["keep_awake"], true);
    let id = claude["id"].as_i64().unwrap();

    let (status, edited) = app
        .json(
            Method::PUT,
            &format!("/api/profiles/{id}"),
            Some(json!({
                "name": "Claude Code",
                "program": "claude",
                "args": ["--remote-control", "{session}", "--model", "opus"],
                "folder": "~/code",
                "env": { "EDITOR": "vim" },
                "keep_awake": false,
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{edited}");
    assert_eq!(edited["folder"], "~/code");
    assert_eq!(edited["env"]["EDITOR"], "vim");
    assert_eq!(edited["login_hint"], "", "fields left out are cleared");

    let (status, body) = app
        .json(Method::DELETE, &format!("/api/profiles/{id}"), None)
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "builtin_profile");

    let (status, reset) = app
        .json(Method::POST, &format!("/api/profiles/{id}/reset"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{reset}");
    assert_eq!(reset["args"], claude["args"]);
    assert_eq!(reset["folder"], "~/c0d3r");
    assert_eq!(reset["login_hint"], claude["login_hint"]);
}

#[tokio::test]
async fn custom_profiles_are_checked_stored_and_deleted() {
    let app = start().await;
    let (status, body) = app
        .json(
            Method::POST,
            "/api/profiles",
            Some(json!({ "name": "Codex", "program": "codex; id" })),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["field"], "program");
    let (status, body) = app
        .json(
            Method::POST,
            "/api/profiles",
            Some(json!({ "name": "Codex", "program": "codex", "shell": "/bin/sh" })),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "unknown fields: {body}"
    );
    let (status, body) = app
        .json(
            Method::POST,
            "/api/profiles",
            Some(json!({ "name": "Claude Code", "program": "claude" })),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["field"], "name");

    let (status, created) = app
        .json(
            Method::POST,
            "/api/profiles",
            Some(json!({ "name": "Codex", "program": "codex", "args": ["--yolo"] })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["builtin"], Value::Null);
    assert_eq!(created["folder"], "~/c0d3r");
    let id = created["id"].as_i64().unwrap();
    assert_eq!(profiles(&app).await.len(), 6);
    let (status, body) = app
        .json(Method::POST, &format!("/api/profiles/{id}/reset"), None)
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let (status, _) = app
        .json(Method::DELETE, &format!("/api/profiles/{id}"), None)
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = app
        .json(Method::GET, &format!("/api/profiles/{id}"), None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

async fn start_session(app: &TestApp, id: i64, body: Value) -> (StatusCode, Value) {
    app.json(
        Method::POST,
        &format!("/api/machines/{id}/sessions"),
        Some(body),
    )
    .await
}

async fn session(app: &TestApp, id: i64, name: &str) -> Option<Value> {
    let (status, body) = app
        .json(Method::GET, &format!("/api/machines/{id}/sessions"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body.as_array()
        .unwrap()
        .iter()
        .find(|session| session["name"] == name)
        .cloned()
}

async fn exited(app: &TestApp, id: i64, name: &str) -> Value {
    for _ in 0..100 {
        if let Some(session) = session(app, id, name).await
            && session["running"] == false
            && session["exit_status"].is_number()
        {
            return session;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("{name} did not exit: {:?}", session(app, id, name).await);
}

/// What an agent session on this machine reports for keep-awake, from what
/// detection found there. The machine is the host running the test: without
/// systemd nothing keeps it awake; a CI runner's systemd lets an SSH session
/// hold idle sleep only; a machine with the polkit rule holds both.
async fn expected_keep_awake(app: &TestApp, id: i64) -> &'static str {
    let (status, ssh) = app
        .json(Method::GET, &format!("/api/machines/{id}/ssh"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{ssh}");
    let detected = &ssh["capabilities"]["keep_awake"];
    match (detected["method"].as_str(), detected["what"].as_str()) {
        (None, _) => "no",
        (Some("caffeinate"), _) | (Some("systemd_inhibit"), Some("sleep_and_idle")) => "full",
        (Some("systemd_inhibit"), Some("idle")) => "idle",
        _ => panic!("unexpected keep-awake: {detected}"),
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn opencode_profile_runs_the_detected_cli_in_the_project() {
    use std::{fs, os::unix::fs::PermissionsExt};

    if !have_tmux() {
        return;
    }
    let app = start().await;
    let sshd = TestSshd::start("opencode").await;
    let bin = sshd.home.join(".opencode/bin");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(sshd.home.join("project")).unwrap();
    let program = bin.join("opencode");
    fs::write(
        &program,
        r#"#!/bin/sh
if [ "$1" = --version ]; then echo 2.0.0; exit; fi
[ "$#" -eq 0 ] || exit 90
[ "${PWD##*/}" = project ] || exit 91
echo 'https://example.com/opencode-test'
exit 24
"#,
    )
    .unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
    let id = ready_machine(&app, &sshd).await;
    let mut caps = app.db.capabilities(id).await.unwrap().unwrap().capabilities;
    assert!(caps.tools.opencode.is_some(), "OpenCode should be detected");
    // Never start a real globally installed agent if it takes precedence in PATH.
    caps.tools.opencode = Some(lan_c0d3r::detect::Tool {
        path: program.to_string_lossy().into_owned(),
        version: Some("2.0.0".into()),
    });
    app.db.store_capabilities(id, &caps).await.unwrap();
    let profile = named(&profiles(&app).await, "OpenCode")["id"].clone();
    let (status, body) = start_session(
        &app,
        id,
        json!({ "name": "oc-project", "profile": profile, "folder": "~/project" }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["profile"], profile);
    assert_eq!(exited(&app, id, "oc-project").await["exit_status"], 24);
    let (status, links) = app
        .json(
            Method::GET,
            &format!("/api/machines/{id}/sessions/oc-project/links"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{links}");
    assert_eq!(links["links"], json!(["https://example.com/opencode-test"]));
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn copilot_profile_runs_the_detected_cli_in_the_project() {
    use std::{fs, os::unix::fs::PermissionsExt};

    if !have_tmux() {
        return;
    }
    let app = start().await;
    let sshd = TestSshd::start("copilot").await;
    let bin = sshd.home.join(".local/bin");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(sshd.home.join("project")).unwrap();
    let program = bin.join("copilot");
    fs::write(
        &program,
        r#"#!/bin/sh
if [ "$1" = --version ]; then echo GitHub Copilot CLI 1.0.0; exit; fi
[ "$*" = --resume ] && exit 25
[ "$#" -eq 0 ] || exit 90
[ "${PWD##*/}" = project ] || exit 91
echo 'https://example.com/copilot-test'
exit 24
"#,
    )
    .unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
    let id = ready_machine(&app, &sshd).await;
    let mut caps = app.db.capabilities(id).await.unwrap().unwrap().capabilities;
    assert!(
        caps.tools.copilot.is_some(),
        "GitHub Copilot CLI should be detected"
    );
    // Never start a real globally installed agent if it takes precedence in PATH.
    caps.tools.copilot = Some(lan_c0d3r::detect::Tool {
        path: program.to_string_lossy().into_owned(),
        version: Some("GitHub Copilot CLI 1.0.0".into()),
    });
    app.db.store_capabilities(id, &caps).await.unwrap();
    let profile = named(&profiles(&app).await, "GitHub Copilot CLI")["id"].clone();
    let (status, body) = start_session(
        &app,
        id,
        json!({ "name": "cp-project", "profile": profile, "folder": "~/project" }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["profile"], profile);
    assert_eq!(exited(&app, id, "cp-project").await["exit_status"], 24);
    let (status, links) = app
        .json(
            Method::GET,
            &format!("/api/machines/{id}/sessions/cp-project/links"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{links}");
    assert_eq!(links["links"], json!(["https://example.com/copilot-test"]));

    let (status, body) = start_session(
        &app,
        id,
        json!({ "name": "cp-resumed", "profile": profile, "folder": "~/project", "resume": true }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(exited(&app, id, "cp-resumed").await["exit_status"], 25);
    let (status, body) =
        start_session(&app, id, json!({ "name": "sh-resumed", "resume": true })).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["field"], "resume");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_runs_exits_and_restarts() {
    if !have_tmux() {
        return;
    }
    let app = start().await;
    let sshd = TestSshd::start("agents").await;
    let id = ready_machine(&app, &sshd).await;
    let folder = sshd.home.join("project");
    std::fs::create_dir_all(&folder).unwrap();

    // An "agent" that prints a sign-in link, where it runs and its locale.
    let (status, profile) = app
        .json(
            Method::POST,
            "/api/profiles",
            Some(json!({
                "name": "Echo agent",
                "program": "/bin/sh",
                "args": [
                    "-c",
                    "echo \"in $PWD as $1, LANG=${LANG:-none}\"; \
                     echo 'sign in: https://example.com/login?code=42'; exit 3",
                    "zero",
                    "{session} on {machine}",
                ],
                "folder": "~/project",
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{profile}");
    let profile_id = profile["id"].as_i64().unwrap();

    let (status, created) =
        start_session(&app, id, json!({ "name": "agent", "profile": profile_id })).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["profile"], profile_id);

    let done = exited(&app, id, "agent").await;
    assert_eq!(done["exit_status"], 3);
    assert_eq!(done["profile"], profile_id);
    assert_eq!(done["keep_awake"], expected_keep_awake(&app, id).await);

    let (status, links) = app
        .json(
            Method::GET,
            &format!("/api/machines/{id}/sessions/agent/links"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{links}");
    assert_eq!(links["links"], json!(["https://example.com/login?code=42"]));

    let (status, _) = app
        .json(
            Method::POST,
            &format!("/api/machines/{id}/sessions/agent/restart"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(exited(&app, id, "agent").await["exit_status"], 3);

    // The commands quoted the profile's arguments; the machine name and the
    // session name filled the placeholder.
    let commands = sshd.commands.lock().unwrap().clone();
    let start = commands
        .iter()
        .find(|command| command.contains("'agent'") && command.starts_with("/bin/sh -s --"))
        .expect("the session was started with the script");
    let machine = app
        .json(Method::GET, &format!("/api/machines/{id}"), None)
        .await
        .1["name"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(start.contains(&format!("'agent on {machine}'")), "{start}");
    assert!(start.contains("'~/project'"), "{start}");

    // A shell session keeps M3's behaviour, and can start elsewhere.
    let (status, shell) =
        start_session(&app, id, json!({ "name": "shell", "folder": "~/project" })).await;
    assert_eq!(status, StatusCode::CREATED, "{shell}");
    assert_eq!(shell["running"], true);
    assert_eq!(shell["profile"], Value::Null);
    let (status, body) = app
        .json(
            Method::POST,
            &format!("/api/machines/{id}/sessions/shell/restart"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "still_running");
}

#[tokio::test]
async fn agent_sessions_are_checked_before_they_start() {
    if !have_tmux() {
        return;
    }
    let app = start().await;
    let sshd = TestSshd::start("agent-checks").await;
    let id = ready_machine(&app, &sshd).await;

    let mut cases = vec![
        (
            json!({ "name": "a", "profile": 9999 }),
            "profile",
            "no such profile",
        ),
        (
            json!({ "name": "a", "folder": "code" }),
            "folder",
            "absolute path",
        ),
        (
            json!({ "name": "a", "folder": "~/no/such/folder" }),
            "folder",
            "is not a folder",
        ),
    ];
    // A built-in profile whose agent detection did not find (this machine is
    // the test's own: it may have either). Never start a real agent here.
    let (_, ssh) = app
        .json(Method::GET, &format!("/api/machines/{id}/ssh"), None)
        .await;
    let all = profiles(&app).await;
    for (tool, name) in [
        ("agy", "Antigravity CLI"),
        ("claude", "Claude Code"),
        ("codex", "Codex CLI"),
        ("opencode", "OpenCode"),
        ("copilot", "GitHub Copilot CLI"),
    ] {
        if ssh["capabilities"]["tools"][tool].is_null() {
            let profile = named(&all, name)["id"].clone();
            cases.push((
                json!({ "name": "a", "profile": profile }),
                "profile",
                "not found",
            ));
            break;
        }
    }
    for (body, field, message) in cases {
        let (status, answer) = start_session(&app, id, body.clone()).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}: {answer}");
        assert_eq!(answer["field"], field, "{body}: {answer}");
        assert!(
            answer["error"].as_str().unwrap().contains(message),
            "{body}: {answer}"
        );
    }
    assert!(session(&app, id, "a").await.is_none());

    let (status, body) = app
        .json(
            Method::GET,
            &format!("/api/machines/{id}/sessions/nope/links"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["code"], "no_session");
}
