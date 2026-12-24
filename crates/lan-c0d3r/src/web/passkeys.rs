//! Optional second verification for direct host shells. Management challenges
//! are single use, tied to the signed-in device, operation and exact origin.
//! Terminal challenges never leave the socket handler that issued them.
use super::{
    api::{ApiError, ApiResult, AppState},
    auth::Caller,
};
use axum::{
    Extension, Json, Router,
    extract::{
        State,
        ws::{Message, WebSocket},
    },
    http::{HeaderMap, StatusCode, header},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use tokio::sync::Mutex;
use webauthn_rs::prelude::*;

const KEY: &str = "host_passkey";
const TTL: Duration = Duration::from_secs(90);

#[derive(Serialize, Deserialize)]
struct Stored {
    origin: String,
    key: Passkey,
    #[serde(default)]
    metadata: Option<PasskeyMetadata>,
}

// Display-only, unverified hints from enrollment. None is used to
// authorize a session or change the credential's registered origin.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct PasskeyMetadata {
    provider: Option<String>,
    os: Option<String>,
    registered_at: i64,
    attachment: Option<String>,
    transports: Vec<String>,
}

fn registration_os(agent: &str) -> Option<String> {
    let os = if agent.contains("Android") {
        "Android"
    } else if agent.contains("iPhone") || agent.contains("iPad") || agent.contains("iPod") {
        "iOS / iPadOS"
    } else if agent.contains("Windows") {
        "Windows"
    } else if agent.contains("CrOS") {
        "ChromeOS"
    } else if agent.contains("Macintosh") || agent.contains("Mac OS X") {
        "macOS"
    } else if agent.contains("Linux") {
        "Linux"
    } else {
        return None;
    };
    Some(os.into())
}

fn provider_label(label: Option<&str>) -> Option<String> {
    label
        .map(|value| {
            value
                .trim()
                .chars()
                .filter(|ch| !ch.is_control())
                .take(60)
                .collect::<String>()
        })
        .filter(|value| !value.is_empty())
}

fn attachment_label(value: Option<&str>) -> Option<String> {
    match value {
        Some("platform") => Some("platform".into()),
        Some("cross-platform") => Some("cross-platform".into()),
        _ => None,
    }
}

fn display_transports(response: &RegisterPublicKeyCredential) -> Vec<String> {
    let Ok(Value::Array(values)) = serde_json::to_value(&response.response.transports) else {
        return Vec::new();
    };
    let allowed = ["usb", "nfc", "ble", "internal", "hybrid", "smart-card"];
    allowed
        .into_iter()
        .filter(|name| values.iter().any(|value| value.as_str() == Some(*name)))
        .map(str::to_owned)
        .collect()
}

enum Action {
    Register(PasskeyRegistration, PasskeyMetadata),
    Remove(PasskeyAuthentication),
}
struct Pending {
    device: i64,
    origin: String,
    started: Instant,
    action: Action,
}
#[derive(Default)]
pub(super) struct Challenges(Mutex<Option<Pending>>);

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/passkey", get(status))
        .route("/passkey/register", post(register))
        .route("/passkey/register/finish", post(registered))
        .route("/passkey/remove", post(remove))
        .route("/passkey/remove/finish", post(removed))
}

fn denied() -> ApiError {
    ApiError::Coded {
        status: StatusCode::FORBIDDEN,
        code: "passkey",
        message: "Passkey verification failed or expired. Use the registered origin and try again."
            .into(),
    }
}

fn relying_party(origin: &str) -> ApiResult<Webauthn> {
    let url = Url::parse(origin).map_err(|_| denied())?;
    let domain = url.domain().ok_or_else(denied)?;
    if url.origin().ascii_serialization() != origin
        || !(url.scheme() == "https" || (domain == "localhost" && url.scheme() == "http"))
    {
        return Err(denied());
    }
    WebauthnBuilder::new(domain, &url)
        .map_err(|_| denied())?
        .rp_name("lan-c0d3r")
        .build()
        .map_err(|_| denied())
}

fn origin(headers: &HeaderMap) -> ApiResult<&str> {
    headers
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(denied)
}

async fn stored(state: &AppState) -> ApiResult<Option<Stored>> {
    state
        .db
        .setting(KEY)
        .await?
        .map(|s| serde_json::from_str(&s).map_err(|_| ApiError::Internal))
        .transpose()
}
async fn persist(state: &AppState, record: &Stored) -> ApiResult<()> {
    state
        .db
        .set_setting(
            KEY,
            serde_json::to_string(record).map_err(|_| ApiError::Internal)?,
        )
        .await?;
    Ok(())
}
async fn status(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> ApiResult<Json<Value>> {
    let record = stored(&state).await?;
    let signed_in = caller.device.is_some();
    Ok(Json(json!({
        "origin": record.as_ref().map(|r| &r.origin),
        "signedIn": signed_in,
        "metadata": if signed_in { record.as_ref().and_then(|r| r.metadata.as_ref()) } else { None },
    })))
}

#[derive(Deserialize)]
struct Code {
    code: String,
}

#[derive(Deserialize)]
struct RegistrationCode {
    code: String,
    #[serde(default)]
    provider: Option<String>,
}

#[derive(Deserialize)]
struct RegistrationFinish {
    #[serde(flatten)]
    credential: RegisterPublicKeyCredential,
    #[serde(default, rename = "authenticatorAttachment")]
    attachment: Option<String>,
}

/// What password managers call the account. It comes from the gateway, never
/// the browser's LAN or tunnel origin.
pub(super) fn account_label(hostname: &str) -> String {
    let hostname = if crate::net::is_dns_name(hostname) {
        hostname
    } else {
        "lan-c0d3r"
    };
    format!("c0d3r:{hostname}")
}

fn start_registration(
    rp: &Webauthn,
    id: Uuid,
    hostname: &str,
) -> ApiResult<(CreationChallengeResponse, PasskeyRegistration)> {
    let label = account_label(hostname);
    rp.start_passkey_registration(id, &label, &label, None)
        .map_err(|_| denied())
}

async fn register(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    Json(input): Json<RegistrationCode>,
) -> ApiResult<Json<CreationChallengeResponse>> {
    let device = caller.device()?.id;
    let origin = origin(&headers)?;
    let rp = relying_party(origin)?;
    state.auth.verify_code(&input.code).await?;
    let mut slot = state.passkeys.0.lock().await;
    if stored(&state).await?.is_some() {
        return Err(denied());
    }
    let mut id = [0; 16];
    getrandom::fill(&mut id).map_err(|_| ApiError::Internal)?;
    let (options, challenge) =
        start_registration(&rp, Uuid::from_bytes(id), &crate::net::hostname())?;
    *slot = Some(Pending {
        device,
        origin: origin.into(),
        started: Instant::now(),
        action: Action::Register(
            challenge,
            PasskeyMetadata {
                provider: provider_label(input.provider.as_deref()),
                os: headers
                    .get(header::USER_AGENT)
                    .and_then(|value| value.to_str().ok())
                    .and_then(registration_os),
                ..PasskeyMetadata::default()
            },
        ),
    });
    Ok(Json(options))
}

fn consume(slot: &mut Option<Pending>, device: i64, origin: &str) -> ApiResult<Action> {
    let candidate = slot.as_ref().ok_or_else(denied)?;
    if candidate.device != device || candidate.origin != origin || candidate.started.elapsed() > TTL
    {
        return Err(denied());
    }
    Ok(slot.take().ok_or_else(denied)?.action)
}

async fn registered(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    Json(response): Json<RegistrationFinish>,
) -> ApiResult<StatusCode> {
    let origin = origin(&headers)?;
    let mut slot = state.passkeys.0.lock().await;
    let Action::Register(challenge, mut metadata) =
        consume(&mut slot, caller.device()?.id, origin)?
    else {
        return Err(denied());
    };
    if stored(&state).await?.is_some() {
        return Err(denied());
    }
    let key = relying_party(origin)?
        .finish_passkey_registration(&response.credential, &challenge)
        .map_err(|_| denied())?;
    metadata.registered_at = crate::db::unix_now();
    metadata.attachment = attachment_label(response.attachment.as_deref());
    metadata.transports = display_transports(&response.credential);
    persist(
        &state,
        &Stored {
            origin: origin.into(),
            key,
            metadata: Some(metadata),
        },
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

fn begin(
    origin: &str,
    record: &Stored,
) -> ApiResult<(RequestChallengeResponse, PasskeyAuthentication)> {
    if origin != record.origin {
        return Err(denied());
    }
    relying_party(origin)?
        .start_passkey_authentication(std::slice::from_ref(&record.key))
        .map_err(|_| denied())
}

async fn remove(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    Json(input): Json<Code>,
) -> ApiResult<Json<RequestChallengeResponse>> {
    let device = caller.device()?.id;
    let origin = origin(&headers)?;
    state.auth.verify_code(&input.code).await?;
    let mut slot = state.passkeys.0.lock().await;
    let (options, challenge) = begin(origin, &stored(&state).await?.ok_or_else(denied)?)?;
    *slot = Some(Pending {
        device,
        origin: origin.into(),
        started: Instant::now(),
        action: Action::Remove(challenge),
    });
    Ok(Json(options))
}

async fn verify(
    state: &AppState,
    origin: &str,
    response: PublicKeyCredential,
    challenge: PasskeyAuthentication,
) -> ApiResult<()> {
    let mut record = stored(state).await?.ok_or_else(denied)?;
    if record.origin != origin {
        return Err(denied());
    }
    let result = relying_party(origin)?
        .finish_passkey_authentication(&response, &challenge)
        .map_err(|_| denied())?;
    if !result.user_verified() {
        return Err(denied());
    }
    if record.key.update_credential(&result).ok_or_else(denied)? {
        persist(state, &record).await?
    }
    Ok(())
}

async fn removed(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    Json(response): Json<PublicKeyCredential>,
) -> ApiResult<StatusCode> {
    let origin = origin(&headers)?;
    let mut slot = state.passkeys.0.lock().await;
    let Action::Remove(challenge) = consume(&mut slot, caller.device()?.id, origin)? else {
        return Err(denied());
    };
    verify(&state, origin, response, challenge).await?;
    state
        .db
        .call(|db| {
            db.execute("DELETE FROM settings WHERE name=?1", [KEY])?;
            Ok::<_, crate::db::DbError>(())
        })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn authorize(
    state: &AppState,
    headers: &HeaderMap,
    socket: &mut WebSocket,
) -> ApiResult<()> {
    let Some(record) = stored(state).await? else {
        return Ok(());
    };
    let origin = origin(headers)?;
    let (options, challenge) = begin(origin, &record)?;
    let prompt = json!({"type":"passkey","publicKey":options.public_key});
    let response = tokio::time::timeout(TTL, async {
        socket
            .send(Message::text(prompt.to_string()))
            .await
            .map_err(|_| denied())?;
        let Some(Ok(Message::Text(data))) = socket.recv().await else {
            return Err(denied());
        };
        serde_json::from_str(&data).map_err(|_| denied())
    })
    .await
    .map_err(|_| denied())??;
    let _guard = state.passkeys.0.lock().await;
    verify(state, origin, response, challenge).await
}

#[cfg(test)]
mod tests {
    use super::*;
    const ORIGIN: &str = "https://coder.gate.example.org";

    #[test]
    fn only_exact_secure_dns_origins_or_localhost() {
        for origin in [ORIGIN, "https://coder.local:8443", "http://localhost:9000"] {
            assert!(relying_party(origin).is_ok());
        }
        for origin in [
            "http://coder.lan",
            "https://127.0.0.1",
            "https://[::1]",
            "https://example.org/path",
            "null",
        ] {
            assert!(relying_party(origin).is_err());
        }
    }

    #[test]
    fn enrollment_metadata_is_bounded_and_only_reports_known_platforms() {
        assert_eq!(
            registration_os("Mozilla Android Linux").as_deref(),
            Some("Android")
        );
        assert_eq!(
            registration_os("Mozilla iPhone Mac OS X").as_deref(),
            Some("iOS / iPadOS")
        );
        assert_eq!(
            registration_os("Mozilla Macintosh Intel Mac OS X").as_deref(),
            Some("macOS")
        );
        assert_eq!(
            registration_os("Mozilla Windows NT").as_deref(),
            Some("Windows")
        );
        assert_eq!(
            registration_os("Mozilla CrOS Linux").as_deref(),
            Some("ChromeOS")
        );
        assert_eq!(registration_os("Mozilla Linux").as_deref(), Some("Linux"));
        assert_eq!(registration_os("unknown"), None);
        assert_eq!(
            provider_label(Some("  1Password  ")).as_deref(),
            Some("1Password")
        );
        assert_eq!(provider_label(Some("  ")), None);
        assert_eq!(provider_label(Some(&"a".repeat(100))).unwrap().len(), 60);
        assert_eq!(
            attachment_label(Some("platform")).as_deref(),
            Some("platform")
        );
        assert_eq!(attachment_label(Some("made-up")), None);
    }

    #[test]
    fn registration_finish_accepts_browser_metadata_and_legacy_payload() {
        let response = json!({
            "id": "YQ",
            "rawId": "YQ",
            "type": "public-key",
            "response": {
                "attestationObject": "YQ",
                "clientDataJSON": "YQ",
                "transports": ["internal", "hybrid"]
            },
            "clientExtensionResults": {},
            "authenticatorAttachment": "platform"
        });
        let input: RegistrationFinish = serde_json::from_value(response.clone()).unwrap();
        assert_eq!(input.attachment.as_deref(), Some("platform"));
        assert_eq!(
            display_transports(&input.credential),
            ["internal", "hybrid"]
        );
        let mut legacy = response;
        legacy
            .as_object_mut()
            .unwrap()
            .remove("authenticatorAttachment");
        let input: RegistrationFinish = serde_json::from_value(legacy).unwrap();
        assert_eq!(input.attachment, None);
    }

    #[test]
    fn registration_uses_gateway_hostname_without_changing_user_handle() {
        let rp = relying_party(ORIGIN).unwrap();
        let id = Uuid::from_bytes([42; 16]);
        let (options, _) = start_registration(&rp, id, "pi-zero").unwrap();
        let value = serde_json::to_value(options).unwrap();
        let user = &value["publicKey"]["user"];
        assert_eq!(user["name"].as_str(), Some("c0d3r:pi-zero"));
        assert_eq!(user["displayName"].as_str(), Some("c0d3r:pi-zero"));
        assert!(user["id"].is_string());

        for hostname in ["", "invalid hostname"] {
            let (options, _) = start_registration(&rp, id, hostname).unwrap();
            let value = serde_json::to_value(options).unwrap();
            let fallback = &value["publicKey"]["user"];
            assert_eq!(fallback["name"].as_str(), Some("c0d3r:lan-c0d3r"));
            assert_eq!(fallback["displayName"].as_str(), Some("c0d3r:lan-c0d3r"));
            assert_eq!(fallback["id"], user["id"]);
        }
    }

    fn registration() -> Option<Pending> {
        let (_, challenge) = relying_party(ORIGIN)
            .unwrap()
            .start_passkey_registration(Uuid::nil(), "test", "test", None)
            .unwrap();
        Some(Pending {
            device: 7,
            origin: ORIGIN.into(),
            started: Instant::now(),
            action: Action::Register(challenge, PasskeyMetadata::default()),
        })
    }

    #[test]
    fn registration_is_device_and_origin_bound_short_lived_and_single_use() {
        let mut slot = registration();
        assert!(consume(&mut slot, 8, ORIGIN).is_err());
        assert!(consume(&mut slot, 7, "https://other.example.org").is_err());
        assert!(consume(&mut slot, 7, ORIGIN).is_ok());
        assert!(consume(&mut slot, 7, ORIGIN).is_err());
        let mut slot = registration();
        slot.as_mut().unwrap().started -= TTL + Duration::from_secs(1);
        assert!(consume(&mut slot, 7, ORIGIN).is_err());
    }
}
