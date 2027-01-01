//! Application credentials belong to the gateway, not to the machines.
//! Manual tokens remain ephemeral. App keys and OAuth refresh credentials live
//! in the same private database as SSH keys and TOTP. Bearer tokens are cached
//! in RAM and renewed without replaying any runner API operation.
use super::{Provider, Result, Scope, gitea};
use crate::db::{Db, unix_now};
use rustls::pki_types::{PrivateKeyDer, pem::PemObject};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::Mutex;

const SETTING: &str = "ci_integrations";
const CALLBACK: &str = "/ci-integration-callback";
const GITHUB: &str = "https://api.github.com";
const GITLAB: &str = "https://gitlab.com";
const MAX_RESPONSE: usize = 1024 * 1024;
const TTL: i64 = 20 * 60;

#[derive(Clone, Serialize, Deserialize)]
struct App {
    id: u64,
    slug: String,
    pem: String,
    installations: Vec<Installation>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Installation {
    id: u64,
    account: String,
}
#[derive(Clone, Serialize, Deserialize)]
struct OAuth {
    provider: Provider,
    origin: String,
    client_id: String,
    client_secret: String,
    refresh: String,
}
#[derive(Clone, Serialize, Deserialize)]
struct ForgejoLink {
    instance: String,
    issuer: String,
    subject: String,
    kid: String,
    pem: String,
    public: String,
    audience: Option<String>,
}
#[derive(Default, Serialize, Deserialize)]
struct Stored {
    github: Option<App>,
    oauth: Vec<OAuth>,
    #[serde(default)]
    forgejo: Option<ForgejoLink>,
}
struct Pending {
    device: i64,
    origin: String,
    expires: i64,
    step: Step,
}
enum Step {
    Manifest,
    Install,
    OAuth { config: OAuth, verifier: String },
}
struct Token {
    value: String,
    until: i64,
}
#[derive(Default)]
struct Cache {
    pending: HashMap<String, Pending>,
    tokens: HashMap<String, Token>,
}
pub struct Integrations {
    db: Db,
    inner: Mutex<Cache>,
}

#[derive(Clone)]
pub(super) enum Credential {
    Manual(String),
    Application(Arc<IntegrationCredential>),
}
pub(super) struct IntegrationCredential {
    store: Arc<Integrations>,
    scope: Scope,
}
impl From<String> for Credential {
    fn from(token: String) -> Self {
        Self::Manual(token)
    }
}
impl From<&str> for Credential {
    fn from(token: &str) -> Self {
        Self::Manual(token.into())
    }
}
impl Credential {
    pub(super) fn valid_manual(&self, dash: bool) -> bool {
        match self {
            Self::Application(_) => true,
            Self::Manual(value) => {
                (12..=512).contains(&value.len())
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || (dash && b == b'-'))
            }
        }
    }
    pub(super) fn application(&self) -> bool {
        matches!(self, Self::Application(_))
    }
    pub(super) async fn value(&self) -> Result<String> {
        match self {
            Self::Manual(value) => Ok(value.clone()),
            Self::Application(value) => value.store.token(&value.scope).await,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Start {
    pub provider: Provider,
    #[serde(default)]
    pub public_app: bool,
    pub instance: Option<String>,
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    pub code: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Finish {
    pub state: String,
    pub code: Option<String>,
    pub installation_id: Option<u64>,
}
#[derive(Serialize)]
pub struct ConnectionView {
    pub provider: Provider,
    pub connected: bool,
    pub prepared: bool,
    pub instance: Option<String>,
    pub accounts: Vec<String>,
    pub issuer: Option<String>,
    pub subject: Option<String>,
}
#[derive(Serialize)]
pub struct RepositoryView {
    pub owner: String,
    pub repository: String,
    pub project_id: Option<u64>,
    pub full_name: String,
}

// Keep each response within the provider body limit even for verbose metadata.
const GITHUB_PAGE_SIZE: u64 = 50;

/// GitHub counts all repositories in the installation, including ones we
/// cannot offer to a private runner. Never paginate by the filtered count.
fn append_github_page(data: &Value, page: u64, rows: &mut Vec<RepositoryView>) -> Result<bool> {
    let list = data["repositories"]
        .as_array()
        .ok_or("Invalid repository list.")?;
    let total = data["total_count"]
        .as_u64()
        .ok_or("Missing GitHub repository count.")?;
    let count = list.len() as u64;
    let more = (page - 1) * GITHUB_PAGE_SIZE + count < total;
    if more && count < GITHUB_PAGE_SIZE {
        return Err("Incomplete GitHub repository list. Reload the repositories.".into());
    }
    for repo in list
        .iter()
        .filter(|x| x["private"] == true && x["visibility"] != "internal")
    {
        let owner = repo["owner"]["login"]
            .as_str()
            .ok_or("Missing GitHub repository owner.")?;
        let name = repo["name"]
            .as_str()
            .ok_or("Missing GitHub repository name.")?;
        rows.push(RepositoryView {
            owner: owner.into(),
            repository: name.into(),
            project_id: None,
            full_name: format!("{owner}/{name}"),
        });
    }
    Ok(more)
}

fn nonce() -> Result<String> {
    let mut random = [0u8; 32];
    getrandom::fill(&mut random).map_err(|_| "Could not generate connection state.")?;
    Ok(base64url(&random))
}
fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for x in bytes.chunks(3) {
        let v = (u32::from(x[0]) << 16)
            | (u32::from(*x.get(1).unwrap_or(&0)) << 8)
            | u32::from(*x.get(2).unwrap_or(&0));
        for n in 0..(x.len() + 1) {
            out.push(ALPHABET[((v >> (18 - n * 6)) & 63) as usize] as char);
        }
    }
    out
}
fn github_jwt(app: &App, now: i64) -> Result<String> {
    let key =
        PrivateKeyDer::from_pem_slice(app.pem.as_bytes()).map_err(|_| "Invalid GitHub App key.")?;
    let key = rustls::crypto::ring::sign::any_supported_type(&key)
        .map_err(|_| "Invalid GitHub App signing key.")?;
    let signer = key
        .choose_scheme(&[rustls::SignatureScheme::RSA_PKCS1_SHA256])
        .ok_or("GitHub App requires an RSA key.")?;
    let header = base64url(br#"{"alg":"RS256","typ":"JWT"}"#);
    let claims = base64url(
        json!({"iat":now-60,"exp":now+540,"iss":app.id.to_string()})
            .to_string()
            .as_bytes(),
    );
    let signing = format!("{header}.{claims}");
    let signature = signer
        .sign(signing.as_bytes())
        .map_err(|_| "Could not sign GitHub App authentication.")?;
    Ok(format!("{signing}.{}", base64url(&signature)))
}
fn forgejo_jwt(link: &ForgejoLink, now: i64) -> Result<String> {
    let audience = link
        .audience
        .as_ref()
        .ok_or("Finish configuring the Forgejo audience.")?;
    let key = PrivateKeyDer::from_pem_slice(link.pem.as_bytes())
        .map_err(|_| "Invalid Forgejo signing key.")?;
    let key = rustls::crypto::ring::sign::any_supported_type(&key)
        .map_err(|_| "Invalid Forgejo signing key.")?;
    let signer = key
        .choose_scheme(&[rustls::SignatureScheme::ED25519])
        .ok_or("Invalid Forgejo signing algorithm.")?;
    let header = base64url(
        json!({"alg":"EdDSA","typ":"JWT","kid":link.kid})
            .to_string()
            .as_bytes(),
    );
    let claims = base64url(
        json!({"iss":link.issuer,"sub":link.subject,"aud":audience,"iat":now-5,"exp":now+300})
            .to_string()
            .as_bytes(),
    );
    let signing = format!("{header}.{claims}");
    let sig = signer
        .sign(signing.as_bytes())
        .map_err(|_| "Could not sign Forgejo authentication.")?;
    Ok(format!("{signing}.{}", base64url(&sig)))
}
fn normal_origin(raw: &str) -> Result<String> {
    let url = reqwest::Url::parse(raw).map_err(|_| "Invalid return origin.")?;
    if url.scheme() != "https"
        && !(url.scheme() == "http"
            && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")))
    {
        return Err("Application authorization needs HTTPS.".into());
    }
    if !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("Invalid return origin.".into());
    }
    Ok(url.origin().ascii_serialization())
}
fn callback(origin: &str) -> String {
    format!("{origin}{CALLBACK}")
}
fn fixed_client() -> Result<reqwest::Client> {
    crate::tunnel::https::install_crypto_provider();
    reqwest::Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(std::time::Duration::from_secs(5))
        .timeout(super::API_TIMEOUT)
        .user_agent(concat!("lan-c0d3r/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|_| "Could not initialize CI application client.".into())
}
async fn oauth_client(config: &OAuth) -> Result<reqwest::Client> {
    match config.provider {
        Provider::Gitlab => fixed_client(),
        Provider::Gitea => gitea::pinned_client(&gitea::origin(&config.origin)?).await,
        _ => Err("Unsupported OAuth provider.".into()),
    }
}
async fn response(request: reqwest::RequestBuilder) -> Result<Value> {
    let mut response = request
        .send()
        .await
        .map_err(|_| "Could not reach the application provider.")?;
    if !response.status().is_success() {
        return Err(format!(
            "Application provider returned HTTP {}. Check authorization and permissions.",
            response.status().as_u16()
        ));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Incomplete provider response.")?
    {
        if chunk.len() > MAX_RESPONSE - body.len() {
            return Err("Provider response is too large.".into());
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| "Invalid provider response.".into())
}
fn github_request(
    client: &reqwest::Client,
    method: reqwest::Method,
    path: &str,
    bearer: &str,
) -> reqwest::RequestBuilder {
    client
        .request(method, format!("{GITHUB}{path}"))
        .bearer_auth(bearer)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2026-03-10")
}
fn oauth_paths(provider: Provider) -> Result<(&'static str, &'static str, &'static str)> {
    match provider {
        Provider::Gitlab => Ok((
            "/oauth/authorize",
            "/oauth/token",
            "read_api create_runner manage_runner",
        )),
        Provider::Gitea => Ok((
            "/login/oauth/authorize",
            "/login/oauth/access_token",
            "read:user write:repository",
        )),
        _ => Err("This provider requires a manual token.".into()),
    }
}
#[derive(Deserialize)]
struct Tokens {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: Option<i64>,
    scope: Option<String>,
}
async fn oauth_exchange(config: &OAuth, parameters: &[(&str, &str)]) -> Result<Tokens> {
    let (_, path, _) = oauth_paths(config.provider)?;
    let mut form = reqwest::Url::parse("https://form.invalid/").expect("literal");
    form.query_pairs_mut()
        .append_pair("client_id", &config.client_id)
        .append_pair("client_secret", &config.client_secret)
        .extend_pairs(parameters.iter().copied());
    let body = form.query().unwrap_or_default().to_owned();
    let value = response(
        oauth_client(config)
            .await?
            .post(format!("{}{path}", config.origin))
            .header("Content-Type", "application/x-www-form-urlencoded")
            .header("Accept", "application/json")
            .body(body),
    )
    .await?;
    let tokens: Tokens =
        serde_json::from_value(value).map_err(|_| "Invalid OAuth token response.")?;
    if let Some(granted) = tokens.scope.as_ref() {
        let (_, _, requested) = oauth_paths(config.provider)?;
        let actual: std::collections::BTreeSet<_> = granted.split_whitespace().collect();
        let wanted: std::collections::BTreeSet<_> = requested.split_whitespace().collect();
        if actual != wanted {
            return Err("Provider returned different scopes than requested. Reauthorize with the required restricted scopes.".into());
        }
    }
    if tokens.access_token.is_empty()
        || tokens.access_token.len() > 32768
        || tokens
            .access_token
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err("Invalid OAuth access token.".into());
    }
    Ok(tokens)
}
fn token_record(tokens: &Tokens) -> Token {
    Token {
        value: tokens.access_token.clone(),
        until: unix_now() + tokens.expires_in.unwrap_or(3600).clamp(60, 86400) - 30,
    }
}
impl Integrations {
    pub fn new(db: Db) -> Self {
        Self {
            db,
            inner: Mutex::default(),
        }
    }
    async fn stored(&self) -> Result<Stored> {
        self.db
            .setting(SETTING)
            .await
            .map_err(|_| "Could not read CI integrations.")?
            .map_or_else(
                || Ok(Stored::default()),
                |value| {
                    serde_json::from_str(&value)
                        .map_err(|_| "Invalid stored CI integration.".into())
                },
            )
    }
    async fn save(&self, value: &Stored) -> Result<()> {
        self.db
            .set_setting(
                SETTING,
                serde_json::to_string(value).map_err(|_| "Could not encode CI integrations.")?,
            )
            .await
            .map_err(|_| "Could not save CI integrations.".into())
    }
    pub async fn views(&self) -> Result<Vec<ConnectionView>> {
        let settings = self.stored().await?;
        Ok([
            Provider::Github,
            Provider::Gitlab,
            Provider::Gitea,
            Provider::Forgejo,
        ]
        .into_iter()
        .map(|provider| {
            let oauth = settings.oauth.iter().find(|x| x.provider == provider);
            let accounts = if provider == Provider::Github {
                settings
                    .github
                    .as_ref()
                    .map(|app| {
                        app.installations
                            .iter()
                            .map(|i| i.account.clone())
                            .collect()
                    })
                    .unwrap_or_default()
            } else {
                vec![]
            };
            let forgejo = if provider == Provider::Forgejo {
                settings.forgejo.as_ref()
            } else {
                None
            };
            ConnectionView {
                provider,
                connected: if provider == Provider::Github {
                    !accounts.is_empty()
                } else if provider == Provider::Forgejo {
                    forgejo.is_some_and(|x| x.audience.is_some())
                } else {
                    oauth.is_some()
                },
                prepared: if provider == Provider::Github {
                    settings.github.is_some()
                } else {
                    forgejo.is_some()
                },
                instance: oauth
                    .map(|x| x.origin.clone())
                    .or_else(|| forgejo.map(|x| x.instance.clone())),
                accounts,
                issuer: forgejo.map(|x| x.issuer.clone()),
                subject: forgejo.map(|x| x.subject.clone()),
            }
        })
        .collect())
    }
    fn pending(cache: &mut Cache, device: i64, origin: String, step: Step) -> Result<String> {
        cache.pending.retain(|_, p| p.expires > unix_now());
        if cache.pending.len() >= 16 {
            return Err("Too many pending application connections. Try again later.".into());
        }
        let state = nonce()?;
        cache.pending.insert(
            state.clone(),
            Pending {
                device,
                origin,
                expires: unix_now() + TTL,
                step,
            },
        );
        Ok(state)
    }
    pub async fn start(&self, device: i64, origin: &str, start: Start) -> Result<Value> {
        let origin = normal_origin(origin)?;
        let mut cache = self.inner.lock().await;
        let mut stored = self.stored().await?;
        if start.provider == Provider::Forgejo {
            if !origin.starts_with("https://") {
                return Err("Forgejo requires a trusted HTTPS gateway origin.".into());
            }
            let instance = gitea::origin(start.instance.as_deref().unwrap_or_default())?;
            let client = gitea::pinned_client(&instance).await?;
            let instance = instance.as_str().trim_end_matches('/').to_owned();
            let version = response(client.get(format!("{instance}/api/v1/version"))).await?;
            let major = version["version"]
                .as_str()
                .unwrap_or_default()
                .split('.')
                .next()
                .unwrap_or_default()
                .parse::<u64>()
                .unwrap_or_default();
            if major < 16 {
                return Err("Authorized Integrations require Forgejo 16 or later. Use an access token instead.".into());
            }
            if stored.forgejo.is_some() {
                return Err(
                    "Disconnect the previous Forgejo configuration before creating a new issuer."
                        .into(),
                );
            }
            let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ED25519)
                .map_err(|_| "Could not generate the Forgejo signing key.")?;
            let id = nonce()?;
            stored.forgejo = Some(ForgejoLink {
                instance,
                issuer: format!("{origin}/api/integrations/forgejo"),
                subject: format!("lan-c0d3r:{id}"),
                kid: nonce()?,
                public: base64url(key.public_key_raw()),
                pem: key.serialize_pem(),
                audience: None,
            });
            self.save(&stored).await?;
            return Ok(json!({"forgejo_setup":true}));
        }
        if start.provider == Provider::Github {
            if let Some(app) = stored.github {
                let state = Self::pending(&mut cache, device, origin, Step::Install)?;
                return Ok(
                    json!({"url":format!("https://github.com/apps/{}/installations/new?state={state}",app.slug)}),
                );
            }
            let state = Self::pending(&mut cache, device, origin.clone(), Step::Manifest)?;
            // GitHub requires a URL inside hook_attributes even with delivery disabled.
            let manifest = json!({
                "name": format!("lan-c0d3r ({})", &state[..8]),
                "url": origin,
                "redirect_url": callback(&origin),
                "setup_url": callback(&origin),
                "public": start.public_app,
                "hook_attributes": {"active": false, "url": origin},
                "default_permissions": {
                    "administration": "write",
                    "organization_self_hosted_runners": "write",
                    "metadata": "read"
                },
                "default_events": []
            });
            return Ok(
                json!({"url":format!("https://github.com/settings/apps/new?state={state}"),"manifest":manifest}),
            );
        }
        let (authorize, _, scopes) = oauth_paths(start.provider)?;
        let instance = match start.provider {
            Provider::Gitlab => GITLAB.to_owned(),
            Provider::Gitea => gitea::origin(start.instance.as_deref().unwrap_or_default())?
                .as_str()
                .trim_end_matches('/')
                .to_owned(),
            _ => return Err("Use a manual token for this provider.".into()),
        };
        let config = OAuth {
            provider: start.provider,
            origin: instance.clone(),
            client_id: start.client_id.unwrap_or_default(),
            client_secret: start.client_secret.unwrap_or_default(),
            refresh: String::new(),
        };
        if config.client_id.is_empty()
            || config.client_id.len() > 512
            || config.client_secret.is_empty()
            || config.client_secret.len() > 512
        {
            return Err("Enter the OAuth application ID and secret.".into());
        }
        // Scoped OAuth for Gitea must not silently fall back to full access on older servers.
        if config.provider == Provider::Gitea {
            let v = response(
                oauth_client(&config)
                    .await?
                    .get(format!("{instance}/api/v1/version")),
            )
            .await?;
            let version = v["version"]
                .as_str()
                .unwrap_or_default()
                .split('.')
                .take(2)
                .map(str::parse::<u64>)
                .collect::<std::result::Result<Vec<_>, _>>()
                .unwrap_or_default();
            if version.as_slice() < [1, 27].as_slice() {
                return Err("Scoped application authorization requires Gitea 1.27 or later. Use a scoped access token instead.".into());
            }
        }
        let verifier = nonce()?;
        use sha2::{Digest, Sha256};
        let challenge = base64url(&Sha256::digest(verifier.as_bytes()));
        let state = Self::pending(
            &mut cache,
            device,
            origin.clone(),
            Step::OAuth {
                config: config.clone(),
                verifier,
            },
        )?;
        let mut url = reqwest::Url::parse(&format!("{instance}{authorize}"))
            .map_err(|_| "Invalid authorization origin.")?;
        url.query_pairs_mut()
            .append_pair("client_id", &config.client_id)
            .append_pair("redirect_uri", &callback(&origin))
            .append_pair("response_type", "code")
            .append_pair("state", &state)
            .append_pair("scope", scopes)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256");
        Ok(json!({"url":url.as_str()}))
    }
    pub async fn finish(&self, device: i64, origin: &str, input: Finish) -> Result<Value> {
        let origin = normal_origin(origin)?;
        let mut cache = self.inner.lock().await;
        let p = cache
            .pending
            .get(&input.state)
            .ok_or("Connection request expired or already used.")?;
        if p.device != device || p.origin != origin || p.expires <= unix_now() {
            return Err("Connection request expired or belongs to a different device.".into());
        }
        let p = cache.pending.remove(&input.state).expect("checked");
        let mut stored = self.stored().await?;
        match p.step {
            Step::Manifest => {
                let code = input
                    .code
                    .filter(|c| super::identifier(c, 128))
                    .ok_or("Missing or invalid GitHub manifest code.")?;
                let data = response(
                    fixed_client()?
                        .post(format!("{GITHUB}/app-manifests/{code}/conversions"))
                        .header("Accept", "application/vnd.github+json"),
                )
                .await?;
                let app = App {
                    id: data["id"]
                        .as_u64()
                        .filter(|id| *id > 0)
                        .ok_or("Missing GitHub App ID.")?,
                    slug: data["slug"]
                        .as_str()
                        .filter(|s| super::identifier(s, 100))
                        .ok_or("Missing GitHub App name.")?
                        .into(),
                    pem: data["pem"]
                        .as_str()
                        .filter(|s| s.len() < 16384)
                        .ok_or("Missing GitHub App key.")?
                        .into(),
                    installations: vec![],
                };
                github_jwt(&app, unix_now())?;
                if stored.github.is_some() {
                    return Err("Another GitHub App was already connected.".into());
                }
                let state = Self::pending(&mut cache, device, origin, Step::Install)?;
                let url = format!(
                    "https://github.com/apps/{}/installations/new?state={state}",
                    app.slug
                );
                stored.github = Some(app);
                self.save(&stored).await?;
                Ok(json!({"url":url}))
            }
            Step::Install => {
                let id = input
                    .installation_id
                    .filter(|id| *id > 0)
                    .ok_or("Missing GitHub installation.")?;
                let app = stored
                    .github
                    .as_mut()
                    .ok_or("GitHub App no longer connected.")?;
                let jwt = github_jwt(app, unix_now())?;
                let data = response(github_request(
                    &fixed_client()?,
                    reqwest::Method::GET,
                    &format!("/app/installations/{id}"),
                    &jwt,
                ))
                .await?;
                if data["id"].as_u64() != Some(id)
                    || data["app_id"].as_u64() != Some(app.id)
                    || !data["suspended_at"].is_null()
                {
                    return Err("GitHub installation could not be verified.".into());
                }
                let account = data["account"]["login"]
                    .as_str()
                    .filter(|s| super::identifier(s, 100))
                    .ok_or("GitHub installation has no account.")?
                    .to_owned();
                app.installations
                    .retain(|i| !i.account.eq_ignore_ascii_case(&account));
                if app.installations.len() >= 16 {
                    return Err("The GitHub App installation limit has been reached.".into());
                }
                app.installations.push(Installation { id, account });
                self.save(&stored).await?;
                cache.tokens.clear();
                Ok(json!({"connected":true}))
            }
            Step::OAuth {
                mut config,
                verifier,
            } => {
                let code = input
                    .code
                    .filter(|x| {
                        !x.is_empty() && x.len() <= 2048 && !x.bytes().any(|b| b.is_ascii_control())
                    })
                    .ok_or("Missing OAuth authorization code.")?;
                let redirect = callback(&origin);
                let tokens = oauth_exchange(
                    &config,
                    &[
                        ("grant_type", "authorization_code"),
                        ("code", &code),
                        ("redirect_uri", &redirect),
                        ("code_verifier", &verifier),
                    ],
                )
                .await?;
                if config.provider == Provider::Gitea {
                    let identity = response(
                        oauth_client(&config)
                            .await?
                            .get(format!("{}/api/v1/user", config.origin))
                            .bearer_auth(&tokens.access_token),
                    )
                    .await?;
                    if identity["is_admin"].as_bool() != Some(false) {
                        return Err("Use a dedicated non-site-administrator Gitea account for runner management.".into());
                    }
                }
                config.refresh = tokens
                    .refresh_token
                    .clone()
                    .filter(|s| !s.is_empty() && s.len() <= 32768)
                    .ok_or("Provider did not issue a refresh token.")?;
                stored.oauth.retain(|a| a.provider != config.provider);
                let key = format!("oauth:{:?}", config.provider);
                stored.oauth.push(config);
                self.save(&stored).await?;
                cache.tokens.insert(key, token_record(&tokens));
                Ok(json!({"connected":true}))
            }
        }
    }
    pub async fn complete_forgejo(&self, audience: String) -> Result<()> {
        let _cache = self.inner.lock().await;
        let mut stored = self.stored().await?;
        let link = stored
            .forgejo
            .as_mut()
            .ok_or("Prepare the Forgejo issuer first.")?;
        if audience.is_empty()
            || audience.len() > 128
            || !audience
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'-' | b'_'))
        {
            return Err("Enter the audience from Forgejo's Authorized Integration.".into());
        }
        link.audience = Some(audience);
        let token = forgejo_jwt(link, unix_now())?;
        let client = gitea::pinned_client(&gitea::origin(&link.instance)?).await?;
        let identity = response(
            client
                .get(format!("{}/api/v1/user", link.instance))
                .bearer_auth(&token),
        )
        .await?;
        if identity["is_admin"].as_bool() != Some(false) {
            return Err(
                "Use a dedicated non-site-administrator Forgejo account for runner management."
                    .into(),
            );
        }
        let data = response(
            client
                .get(format!("{}/api/v1/user/repos?limit=1", link.instance))
                .bearer_auth(token),
        )
        .await?;
        if !data.is_array() {
            return Err("Could not verify the Forgejo integration.".into());
        }
        self.save(&stored).await
    }
    /// Public OIDC metadata and key only. No signing/token endpoint is exposed.
    pub async fn forgejo_public(&self, keys: bool) -> Result<Value> {
        let link = self
            .stored()
            .await?
            .forgejo
            .ok_or("Forgejo issuer is not configured.")?;
        if keys {
            Ok(
                json!({"keys":[{"kty":"OKP","crv":"Ed25519","alg":"EdDSA","use":"sig","kid":link.kid,"x":link.public}]}),
            )
        } else {
            Ok(
                json!({"issuer":link.issuer,"jwks_uri":format!("{}/.well-known/jwks.json",link.issuer),"id_token_signing_alg_values_supported":["EdDSA"]}),
            )
        }
    }
    pub async fn disconnect(&self, provider: Provider) -> Result<()> {
        let mut cache = self.inner.lock().await;
        let mut stored = self.stored().await?;
        if provider == Provider::Github {
            stored.github = None;
        } else if provider == Provider::Forgejo {
            stored.forgejo = None;
        } else {
            stored.oauth.retain(|x| x.provider != provider);
        }
        cache.pending.clear();
        cache.tokens.clear();
        self.save(&stored).await
    }
    pub(super) async fn credential(self: &Arc<Self>, scope: Scope) -> Result<Credential> {
        let stored = self.stored().await?;
        match &scope {
            Scope::Repository { owner, .. } | Scope::Organization { owner, .. } => {
                if !stored.github.as_ref().is_some_and(|app| {
                    app.installations
                        .iter()
                        .any(|i| i.account.eq_ignore_ascii_case(owner))
                }) {
                    return Err("Connect a GitHub App installation for this account first.".into());
                }
            }
            Scope::GitlabProject { .. } => {
                if !stored.oauth.iter().any(|x| x.provider == Provider::Gitlab) {
                    return Err("Connect GitLab OAuth first.".into());
                }
            }
            Scope::GiteaRepository { instance, .. } => {
                let origin = gitea::origin(instance)?;
                if !stored.oauth.iter().any(|x| {
                    x.provider == Provider::Gitea
                        && x.origin == origin.as_str().trim_end_matches('/')
                }) {
                    return Err("Connect the matching Gitea instance first.".into());
                }
            }
            Scope::ForgejoRepository { instance, .. } => {
                let origin = gitea::origin(instance)?;
                if !stored.forgejo.as_ref().is_some_and(|x| {
                    x.audience.is_some() && x.instance == origin.as_str().trim_end_matches('/')
                }) {
                    return Err("Connect the matching Forgejo authorized integration first.".into());
                }
            }
        }
        Ok(Credential::Application(Arc::new(IntegrationCredential {
            store: Arc::clone(self),
            scope,
        })))
    }
    async fn github_token(
        cache: &mut Cache,
        app: &App,
        installation: u64,
        repo: Option<&str>,
        org: bool,
    ) -> Result<String> {
        cache.tokens.retain(|_, t| t.until > unix_now());
        if cache.tokens.len() >= 256 {
            cache.tokens.clear();
        }
        let key = format!("github:{installation}:{}:{org}", repo.unwrap_or(""));
        if let Some(token) = cache.tokens.get(&key).filter(|t| t.until > unix_now()) {
            return Ok(token.value.clone());
        }
        let mut body = json!({"permissions":{"metadata":"read"}});
        if let Some(repo) = repo {
            body = json!({"repositories":[repo],"permissions":{"administration":"write","metadata":"read"}});
        }
        if org {
            body = json!({"permissions":{"organization_self_hosted_runners":"write","metadata":"read"}});
        }
        let jwt = github_jwt(app, unix_now())?;
        let data = response(
            github_request(
                &fixed_client()?,
                reqwest::Method::POST,
                &format!("/app/installations/{installation}/access_tokens"),
                &jwt,
            )
            .header("Content-Type", "application/json")
            .body(body.to_string()),
        )
        .await?;
        let token = data["token"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() < 1024)
            .ok_or("GitHub did not issue an installation token.")?
            .to_owned();
        cache.tokens.insert(
            key,
            Token {
                value: token.clone(),
                until: unix_now() + 45 * 60,
            },
        );
        Ok(token)
    }
    async fn oauth_token(
        &self,
        cache: &mut Cache,
        stored: &mut Stored,
        provider: Provider,
        origin: Option<&str>,
    ) -> Result<String> {
        let key = format!("oauth:{provider:?}");
        let index = stored
            .oauth
            .iter()
            .position(|x| x.provider == provider && origin.is_none_or(|o| o == x.origin))
            .ok_or("Application is no longer connected.")?;
        if let Some(token) = cache.tokens.get(&key).filter(|t| t.until > unix_now()) {
            return Ok(token.value.clone());
        }
        let config = &stored.oauth[index];
        let tokens = oauth_exchange(
            config,
            &[
                ("grant_type", "refresh_token"),
                ("refresh_token", &config.refresh),
            ],
        )
        .await?;
        if let Some(refresh) = tokens
            .refresh_token
            .as_ref()
            .filter(|s| !s.is_empty() && s.len() <= 32768)
        {
            stored.oauth[index].refresh = refresh.clone();
        }
        self.save(stored).await?;
        let token = token_record(&tokens);
        let value = token.value.clone();
        cache.tokens.insert(key, token);
        Ok(value)
    }
    async fn token(&self, scope: &Scope) -> Result<String> {
        let mut cache = self.inner.lock().await;
        let mut stored = self.stored().await?;
        match scope {
            Scope::Repository { owner, .. } | Scope::Organization { owner, .. } => {
                let app = stored
                    .github
                    .as_ref()
                    .ok_or("GitHub App was disconnected.")?;
                let install = app
                    .installations
                    .iter()
                    .find(|i| i.account.eq_ignore_ascii_case(owner))
                    .ok_or("GitHub App installation not connected.")?;
                let repo = if let Scope::Repository { repository, .. } = scope {
                    Some(repository.as_str())
                } else {
                    None
                };
                Self::github_token(
                    &mut cache,
                    app,
                    install.id,
                    repo,
                    matches!(scope, Scope::Organization { .. }),
                )
                .await
            }
            Scope::GitlabProject { .. } => {
                self.oauth_token(&mut cache, &mut stored, Provider::Gitlab, None)
                    .await
            }
            Scope::GiteaRepository { instance, .. } => {
                self.oauth_token(
                    &mut cache,
                    &mut stored,
                    Provider::Gitea,
                    Some(gitea::origin(instance)?.as_str().trim_end_matches('/')),
                )
                .await
            }
            Scope::ForgejoRepository { instance, .. } => {
                let link = stored
                    .forgejo
                    .as_ref()
                    .filter(|x| {
                        x.instance
                            == gitea::origin(instance)
                                .ok()
                                .map(|u| u.as_str().trim_end_matches('/').to_owned())
                                .unwrap_or_default()
                    })
                    .ok_or("Forgejo application not connected.")?;
                forgejo_jwt(link, unix_now())
            }
        }
    }
    pub async fn repositories(&self, provider: Provider) -> Result<Vec<RepositoryView>> {
        let mut cache = self.inner.lock().await;
        let mut stored = self.stored().await?;
        let mut rows = Vec::new();
        if provider == Provider::Github {
            let app = stored
                .github
                .as_ref()
                .ok_or("Connect the GitHub App first.")?;
            let mut list_tokens = Vec::new();
            for install in &app.installations {
                list_tokens
                    .push(Self::github_token(&mut cache, app, install.id, None, false).await?);
            }
            drop(cache);
            let client = fixed_client()?;
            for token in list_tokens {
                let mut page = 1;
                loop {
                    let data = response(github_request(
                        &client,
                        reqwest::Method::GET,
                        &format!(
                            "/installation/repositories?per_page={GITHUB_PAGE_SIZE}&page={page}"
                        ),
                        &token,
                    ))
                    .await?;
                    if !append_github_page(&data, page, &mut rows)? {
                        break;
                    }
                    page += 1;
                }
            }
            rows.sort_unstable_by(|a, b| a.full_name.cmp(&b.full_name));
            rows.dedup_by(|a, b| a.full_name == b.full_name);
        } else {
            let (origin, client, token) = if provider == Provider::Forgejo {
                let link = stored
                    .forgejo
                    .as_ref()
                    .ok_or("Connect the Forgejo authorized integration first.")?;
                (
                    link.instance.clone(),
                    gitea::pinned_client(&gitea::origin(&link.instance)?).await?,
                    forgejo_jwt(link, unix_now())?,
                )
            } else {
                let token = self
                    .oauth_token(&mut cache, &mut stored, provider, None)
                    .await?;
                let config = stored
                    .oauth
                    .iter()
                    .find(|x| x.provider == provider)
                    .ok_or("Application not connected.")?;
                (config.origin.clone(), oauth_client(config).await?, token)
            };
            drop(cache);
            for page in 1..=10 {
                let path = if provider == Provider::Gitlab {
                    format!(
                        "/api/v4/projects?membership=true&visibility=private&min_access_level=40&per_page=100&page={page}"
                    )
                } else {
                    format!("/api/v1/user/repos?limit=50&page={page}")
                };
                let data =
                    response(client.get(format!("{origin}{path}")).bearer_auth(&token)).await?;
                let list = data.as_array().ok_or("Invalid project list.")?;
                for repo in list {
                    if provider == Provider::Gitlab && repo["visibility"] == "private" {
                        if let (Some(id), Some(name)) =
                            (repo["id"].as_u64(), repo["path_with_namespace"].as_str())
                        {
                            rows.push(RepositoryView {
                                owner: "".into(),
                                repository: "".into(),
                                project_id: Some(id),
                                full_name: name.into(),
                            });
                        }
                    } else if matches!(provider, Provider::Gitea | Provider::Forgejo)
                        && repo["private"] == true
                        && repo["permissions"]["admin"] == true
                        && let (Some(owner), Some(name)) =
                            (repo["owner"]["login"].as_str(), repo["name"].as_str())
                    {
                        rows.push(RepositoryView {
                            owner: owner.into(),
                            repository: name.into(),
                            project_id: None,
                            full_name: format!("{owner}/{name}"),
                        });
                    }
                }
                if list.len()
                    < if provider == Provider::Gitlab {
                        100
                    } else {
                        50
                    }
                {
                    break;
                }
            }
        }
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_pagination_includes_private_repositories_beyond_the_first_thousand() {
        let mut rows = vec![];
        let public = json!({"private": false});
        let page = json!({"total_count": 1002, "repositories": vec![public; 50]});
        for number in 1..=20 {
            assert!(append_github_page(&page, number, &mut rows).unwrap());
        }
        let last = json!({"total_count": 1002, "repositories": [
            {"private":true,"visibility":"internal"},
            {"private":true,"visibility":"private","owner":{"login":"team"},"name":"last"}
        ]});
        assert!(!append_github_page(&last, 21, &mut rows).unwrap());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].full_name, "team/last");
        assert!(append_github_page(&last, 1, &mut rows).is_err());
    }

    fn start_input(provider: Provider) -> Start {
        Start {
            provider,
            public_app: false,
            instance: None,
            client_id: Some("demo-client".into()),
            client_secret: Some("demo-secret".into()),
            code: "000000".into(),
        }
    }

    #[tokio::test]
    async fn manifest_and_oauth_state_are_device_bound_and_no_secrets_in_views() {
        let store = Integrations::new(Db::open_in_memory().unwrap());
        let start = store
            .start(7, "https://gateway.example", start_input(Provider::Github))
            .await
            .unwrap();
        let url = reqwest::Url::parse(start["url"].as_str().unwrap()).unwrap();
        let state = url
            .query_pairs()
            .find(|(k, _)| k == "state")
            .unwrap()
            .1
            .to_string();
        assert_eq!(url.origin().ascii_serialization(), "https://github.com");
        assert_eq!(start["manifest"]["public"], false);
        assert_eq!(start["manifest"]["url"], "https://gateway.example");
        assert_eq!(
            start["manifest"]["hook_attributes"],
            json!({"active": false, "url": "https://gateway.example"})
        );
        assert_eq!(start["manifest"]["default_events"], json!([]));
        assert_eq!(
            start["manifest"]["redirect_url"],
            "https://gateway.example/ci-integration-callback"
        );
        assert_eq!(
            start["manifest"]["default_permissions"]["administration"],
            "write"
        );
        assert!(
            store
                .finish(
                    8,
                    "https://gateway.example",
                    Finish {
                        state: state.clone(),
                        code: None,
                        installation_id: None
                    }
                )
                .await
                .is_err()
        );
        assert!(
            store
                .finish(
                    7,
                    "https://other.example",
                    Finish {
                        state: state.clone(),
                        code: None,
                        installation_id: None
                    }
                )
                .await
                .is_err()
        );
        // Valid device consumes state even for an invalid code; replay cannot proceed.
        assert!(
            store
                .finish(
                    7,
                    "https://gateway.example",
                    Finish {
                        state: state.clone(),
                        code: None,
                        installation_id: None
                    }
                )
                .await
                .is_err()
        );
        assert!(
            store
                .finish(
                    7,
                    "https://gateway.example",
                    Finish {
                        state,
                        code: None,
                        installation_id: None
                    }
                )
                .await
                .unwrap_err()
                .contains("already used")
        );
        let start = store
            .start(7, "https://gateway.example", start_input(Provider::Gitlab))
            .await
            .unwrap();
        let url = reqwest::Url::parse(start["url"].as_str().unwrap()).unwrap();
        let q: HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(q["scope"], "read_api create_runner manage_runner");
        assert_eq!(q["code_challenge_method"], "S256");
        assert_eq!(q["code_challenge"].len(), 43);
        assert!(!url.as_str().contains("demo-secret"));
        let views = serde_json::to_string(&store.views().await.unwrap()).unwrap();
        assert!(!views.contains("demo-secret"));
        assert!(!views.contains("demo-client"));
    }

    #[tokio::test]
    async fn forgejo_public_metadata_never_contains_signing_key_and_jwt_is_short_lived() {
        let store = Arc::new(Integrations::new(Db::open_in_memory().unwrap()));
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ED25519).unwrap();
        let link = ForgejoLink {
            instance: "https://forgejo.example".into(),
            issuer: "https://gateway.example/api/integrations/forgejo".into(),
            subject: "lan-c0d3r:example".into(),
            kid: "demo-key".into(),
            pem: key.serialize_pem(),
            public: base64url(key.public_key_raw()),
            audience: Some("u:1:demo".into()),
        };
        let jwt = forgejo_jwt(&link, 1000).unwrap();
        let parts: Vec<_> = jwt.split('.').collect();
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[2].len(), 86); // raw 64-byte Ed25519 signature
        // Verify the exact JWS signing input with the public key distributed
        // through JWKS, rather than only testing the shape of the token.
        let mut signature = Vec::new();
        let mut accum = 0u32;
        let mut bits = 0;
        for byte in parts[2].bytes() {
            let digit = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_"
                .iter()
                .position(|b| *b == byte)
                .unwrap() as u32;
            accum = (accum << 6) | digit;
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                signature.push((accum >> bits) as u8);
            }
        }
        crate::tunnel::https::install_crypto_provider();
        let algorithm = rustls::crypto::CryptoProvider::get_default()
            .unwrap()
            .signature_verification_algorithms
            .mapping
            .iter()
            .find(|(scheme, _)| *scheme == rustls::SignatureScheme::ED25519)
            .unwrap()
            .1[0];
        algorithm
            .verify_signature(
                key.public_key_raw(),
                format!("{}.{}", parts[0], parts[1]).as_bytes(),
                &signature,
            )
            .unwrap();

        let header = base64url(
            json!({"alg":"EdDSA","typ":"JWT","kid":"demo-key"})
                .to_string()
                .as_bytes(),
        );
        assert_eq!(parts[0], header);
        let claims = base64url(
            json!({"iss":link.issuer,"sub":link.subject,"aud":"u:1:demo","iat":995,"exp":1300})
                .to_string()
                .as_bytes(),
        );
        assert_eq!(parts[1], claims);
        store
            .save(&Stored {
                forgejo: Some(link.clone()),
                ..Stored::default()
            })
            .await
            .unwrap();
        let metadata = store.forgejo_public(false).await.unwrap();
        assert_eq!(metadata["issuer"], link.issuer);
        let keys = store.forgejo_public(true).await.unwrap();
        assert_eq!(keys["keys"][0]["x"], link.public);
        assert!(!keys.to_string().contains("PRIVATE KEY"));
        assert!(
            !serde_json::to_string(&store.views().await.unwrap())
                .unwrap()
                .contains("PRIVATE KEY")
        );
        assert!(
            store
                .credential(Scope::ForgejoRepository {
                    instance: "https://other.example".into(),
                    owner: "example".into(),
                    repository: "private".into()
                })
                .await
                .is_err()
        );
        let credential = store
            .credential(Scope::ForgejoRepository {
                instance: link.instance,
                owner: "example".into(),
                repository: "private".into(),
            })
            .await
            .unwrap();
        assert!(credential.application());
        assert_eq!(credential.value().await.unwrap().split('.').count(), 3);
        store.disconnect(Provider::Forgejo).await.unwrap();
        assert!(credential.value().await.is_err());
        assert!(store.forgejo_public(true).await.is_err());
    }
}
