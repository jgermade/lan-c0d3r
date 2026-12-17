//! A fake intergate, for the tunnel tests.
//!
//! - SSH: public-key authentication with the keys `authorize` added, and a
//!   `tcpip-forward` for a granted subdomain on port 80, which takes that
//!   subdomain over from any earlier connection, as intergate does.
//! - HTTPS, with a certificate from a test CA for `gate.test` and
//!   `*.gate.test`: the dashboard's `/client.json` on `gate.test`, and the
//!   tunnels on `<subdomain>.gate.test`. A private subdomain (the default)
//!   answers strangers itself: a redirect to the dashboard's sign-in for a
//!   GET, 401 otherwise. A public one passes the request on, over a
//!   `forwarded-tcpip` channel, one request per connection.
//!
//! `open` gives a channel to the gateway directly, as if a visitor had
//! come in: for raw requests and WebSockets.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lan_coders::auth::COOKIE;
use lan_coders::keys;
use lan_coders::tunnel::Https;
use russh::ChannelStream;
use russh::keys::{PrivateKey, PublicKey};
use russh::server::{self, Auth, Msg, Session};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;

pub const DOMAIN: &str = "gate.test";
pub const DASHBOARD: &str = "https://gate.test";
pub const SUBDOMAIN: &str = "coders";
pub const PUBLIC_HOST: &str = "coders.gate.test";
pub const PUBLIC_URL: &str = "https://coders.gate.test";
/// Found at a port nothing listens on.
pub const CLOSED: &str = "closed.test";
/// Found at the HTTPS front, whose certificate does not name it.
pub const WRONG_NAME: &str = "wrong.test";
/// Where the gate says visitors come from.
const VISITOR: (&str, u32) = ("203.0.113.7", 50123);
const WAIT: Duration = Duration::from_secs(10);

/// The connection that holds a subdomain.
#[derive(Clone)]
struct Forward {
    connection: u64,
    handle: server::Handle,
    /// The key it signed in with.
    key: PublicKey,
}

struct Shared {
    config: Mutex<Arc<server::Config>>,
    authorized: Mutex<Vec<PublicKey>>,
    granted: Mutex<Vec<String>>,
    forwards: watch::Sender<HashMap<String, Forward>>,
    /// One per live SSH connection, to end it.
    kills: Mutex<HashMap<u64, Arc<Notify>>>,
    next_connection: AtomicU64,
    /// Every key that signed in, in order.
    logins: Mutex<Vec<PublicKey>>,
    public: AtomicBool,
    /// `/client.json`'s status and body, when a test chose them.
    client_json: Mutex<Option<(u16, String)>>,
    ssh: SocketAddr,
}

pub struct FakeGate {
    pub ssh: SocketAddr,
    /// The HTTPS front: the dashboard and the tunnels.
    pub front: SocketAddr,
    closed: SocketAddr,
    ca: CertificateDer<'static>,
    shared: Arc<Shared>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

fn ssh_config(host_key: PrivateKey) -> Arc<server::Config> {
    Arc::new(server::Config {
        keys: vec![host_key],
        auth_rejection_time: Duration::ZERO,
        auth_rejection_time_initial: Some(Duration::ZERO),
        inactivity_timeout: None,
        ..Default::default()
    })
}

/// A CA, and a certificate from it for the gate's names.
fn certificates() -> (
    CertificateDer<'static>,
    CertificateDer<'static>,
    PrivateKeyDer<'static>,
) {
    let mut params = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "fake intergate CA");
    params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    params.key_usages = vec![
        rcgen::KeyUsagePurpose::KeyCertSign,
        rcgen::KeyUsagePurpose::DigitalSignature,
    ];
    let ca =
        rcgen::CertifiedIssuer::self_signed(params, rcgen::KeyPair::generate().unwrap()).unwrap();
    let mut params =
        rcgen::CertificateParams::new(vec![DOMAIN.to_string(), format!("*.{DOMAIN}")]).unwrap();
    params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
    let key = rcgen::KeyPair::generate().unwrap();
    let leaf = params.signed_by(&key, &ca).unwrap();
    (
        ca.der().clone(),
        leaf.der().clone(),
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
    )
}

fn install_crypto_provider() {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
}

impl FakeGate {
    /// A gate that grants `SUBDOMAIN` and knows no key yet.
    pub async fn start() -> Self {
        install_crypto_provider();
        let ssh_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ssh = ssh_listener.local_addr().unwrap();
        let front_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let front = front_listener.local_addr().unwrap();
        // A port that was free a moment ago, and that nothing listens on.
        let closed = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap()
        };
        let shared = Arc::new(Shared {
            config: Mutex::new(ssh_config(keys::generate())),
            authorized: Mutex::new(Vec::new()),
            granted: Mutex::new(vec![SUBDOMAIN.to_string()]),
            forwards: watch::Sender::new(HashMap::new()),
            kills: Mutex::new(HashMap::new()),
            next_connection: AtomicU64::new(1),
            logins: Mutex::new(Vec::new()),
            public: AtomicBool::new(false),
            client_json: Mutex::new(None),
            ssh,
        });
        let (ca, leaf, key) = certificates();
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut tls = rustls::ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![leaf], key)
            .unwrap();
        tls.alpn_protocols = vec![b"http/1.1".to_vec()];
        let acceptor = TlsAcceptor::from(Arc::new(tls));
        let tasks = vec![
            tokio::spawn(accept_ssh(ssh_listener, Arc::clone(&shared))),
            tokio::spawn(accept_https(front_listener, acceptor, Arc::clone(&shared))),
        ];
        FakeGate {
            ssh,
            front,
            closed,
            ca,
            shared,
            tasks: Mutex::new(tasks),
        }
    }

    pub fn host_key(&self) -> PublicKey {
        self.shared.config.lock().unwrap().keys[0]
            .public_key()
            .clone()
    }

    pub fn fingerprint(&self) -> String {
        keys::fingerprint(&self.host_key())
    }

    /// Later connections see a new host key, and `/client.json` gives it.
    pub fn change_host_key(&self) {
        *self.shared.config.lock().unwrap() = ssh_config(keys::generate());
    }

    /// Lets in the key on this `authorized_keys`-style line.
    pub fn authorize(&self, line: &str) {
        let key = PublicKey::from_openssh(line).expect("a public key line");
        self.shared.authorized.lock().unwrap().push(key);
    }

    pub fn set_public(&self, public: bool) {
        self.shared.public.store(public, Ordering::SeqCst);
    }

    /// `/client.json` answers this from now on.
    pub fn serve_client_json(&self, status: u16, body: &str) {
        *self.shared.client_json.lock().unwrap() = Some((status, body.to_string()));
    }

    /// What `/client.json` says by default.
    pub fn client_json(&self) -> serde_json::Value {
        self.shared.default_client_json()
    }

    /// How many times a key signed in.
    pub fn logins(&self) -> usize {
        self.shared.logins.lock().unwrap().len()
    }

    /// Waits until `subdomain` is held by a connection that signed in
    /// with the key on `line`.
    pub async fn wait_forward(&self, subdomain: &str, line: &str) {
        let want = PublicKey::from_openssh(line).unwrap();
        let mut forwards = self.shared.forwards.subscribe();
        let found = tokio::time::timeout(
            WAIT,
            forwards.wait_for(|forwards| {
                forwards
                    .get(subdomain)
                    .is_some_and(|forward| forward.key.key_data() == want.key_data())
            }),
        )
        .await;
        assert!(found.is_ok(), "{subdomain} was not forwarded with that key");
    }

    /// Waits until no connection holds `subdomain`.
    pub async fn wait_no_forward(&self, subdomain: &str) {
        let mut forwards = self.shared.forwards.subscribe();
        let gone = tokio::time::timeout(
            WAIT,
            forwards.wait_for(|forwards| !forwards.contains_key(subdomain)),
        )
        .await;
        assert!(gone.is_ok(), "{subdomain} is still forwarded");
    }

    /// Ends every SSH connection, as a gate restart would.
    pub fn drop_connections(&self) {
        for kill in self.shared.kills.lock().unwrap().values() {
            kill.notify_one();
        }
    }

    /// A visitor's connection to the gateway, over the connection that
    /// holds `subdomain`, asking for the forward of `connected`.
    pub async fn open(
        &self,
        subdomain: &str,
        connected: &str,
    ) -> Result<ChannelStream<Msg>, russh::Error> {
        let forward = self
            .shared
            .forwards
            .borrow()
            .get(subdomain)
            .cloned()
            .expect("the subdomain is forwarded");
        let channel = forward
            .handle
            .channel_open_forwarded_tcpip(connected, 80, VISITOR.0, VISITOR.1)
            .await?;
        Ok(channel.into_stream())
    }

    /// Sends `request` (a whole HTTP/1.1 request, which should close the
    /// connection) straight to the gateway; returns the whole response.
    pub async fn raw(&self, request: &str) -> String {
        let mut stream = self.open(SUBDOMAIN, SUBDOMAIN).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut response = Vec::new();
        tokio::time::timeout(WAIT, stream.read_to_end(&mut response))
            .await
            .expect("an answer in time")
            .unwrap();
        String::from_utf8_lossy(&response).into_owned()
    }

    /// A local port whose connections reach the gateway through
    /// `SUBDOMAIN`'s forward, unchanged: the gate without TLS, for clients
    /// that cannot do TLS (the blocking WebSocket client).
    pub async fn plain_front(&self) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let shared = Arc::clone(&self.shared);
        let task = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let forward = shared.forwards.borrow().get(SUBDOMAIN).cloned();
                let Some(forward) = forward else { continue };
                tokio::spawn(async move {
                    let opened = forward
                        .handle
                        .channel_open_forwarded_tcpip(SUBDOMAIN, 80, VISITOR.0, VISITOR.1)
                        .await;
                    if let Ok(channel) = opened {
                        let mut upstream = channel.into_stream();
                        let _ = tokio::io::copy_bidirectional(&mut stream, &mut upstream).await;
                    }
                });
            }
        });
        self.tasks.lock().unwrap().push(task);
        address
    }

    /// The gateway's HTTPS client, trusting only this gate's CA, and
    /// finding the gate's names at the gate.
    pub fn https(&self) -> Https {
        Https::trusting(&[self.ca.to_vec()], &self.names())
    }

    fn names(&self) -> Vec<(&'static str, SocketAddr)> {
        vec![
            (DOMAIN, self.front),
            (PUBLIC_HOST, self.front),
            (WRONG_NAME, self.front),
            (CLOSED, self.closed),
        ]
    }

    /// A browser on the Internet, with the device cookie `cookie` if any.
    pub fn visitor(&self, cookie: Option<&str>) -> reqwest::Client {
        install_crypto_provider();
        let mut headers = reqwest::header::HeaderMap::new();
        if let Some(cookie) = cookie {
            headers.insert(
                reqwest::header::COOKIE,
                format!("{COOKIE}={cookie}").parse().unwrap(),
            );
        }
        let mut builder = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .default_headers(headers)
            .tls_certs_only([reqwest::Certificate::from_der(&self.ca).unwrap()]);
        for (name, address) in self.names() {
            builder = builder.resolve(name, address);
        }
        builder.build().unwrap()
    }
}

impl Drop for FakeGate {
    fn drop(&mut self) {
        for task in self.tasks.lock().unwrap().iter() {
            task.abort();
        }
        self.drop_connections();
    }
}

impl Shared {
    fn default_client_json(&self) -> serde_json::Value {
        let host_key = keys::fingerprint(self.config.lock().unwrap().keys[0].public_key());
        serde_json::json!({
            "server": self.ssh.to_string(),
            "host_key": host_key,
            "domain": DOMAIN,
            "dashboard": DASHBOARD,
            "version": "test",
        })
    }

    fn authorized(&self, key: &PublicKey) -> bool {
        self.authorized
            .lock()
            .unwrap()
            .iter()
            .any(|authorized| authorized.key_data() == key.key_data())
    }
}

async fn accept_ssh(listener: TcpListener, shared: Arc<Shared>) {
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            return;
        };
        let id = shared.next_connection.fetch_add(1, Ordering::SeqCst);
        let kill = Arc::new(Notify::new());
        shared.kills.lock().unwrap().insert(id, Arc::clone(&kill));
        let config = Arc::clone(&shared.config.lock().unwrap());
        let handler = Connection {
            id,
            shared: Arc::clone(&shared),
            key: None,
        };
        let shared = Arc::clone(&shared);
        tokio::spawn(async move {
            if let Ok((_, session)) = server::start_stream(config, stream, handler).await {
                // Dropping the session ends the connection.
                tokio::select! {
                    _ = session => {}
                    _ = kill.notified() => {}
                }
            }
            shared.kills.lock().unwrap().remove(&id);
            shared.forwards.send_if_modified(|forwards| {
                let before = forwards.len();
                forwards.retain(|_, forward| forward.connection != id);
                forwards.len() != before
            });
        });
    }
}

struct Connection {
    id: u64,
    shared: Arc<Shared>,
    /// The key it signed in with.
    key: Option<PublicKey>,
}

impl server::Handler for Connection {
    type Error = russh::Error;

    async fn auth_publickey_offered(
        &mut self,
        _user: &str,
        offer: server::PublicKeyOffer<'_>,
    ) -> Result<Auth, Self::Error> {
        Ok(if self.shared.authorized(offer.public_key) {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }

    async fn auth_publickey(
        &mut self,
        _user: &str,
        key: server::VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        if !self.shared.authorized(key.public_key) {
            return Ok(Auth::reject());
        }
        self.key = Some(key.public_key.clone());
        self.shared
            .logins
            .lock()
            .unwrap()
            .push(key.public_key.clone());
        Ok(Auth::Accept)
    }

    async fn tcpip_forward(
        &mut self,
        address: &str,
        port: &mut u32,
        session: &mut Session,
    ) -> Result<bool, Self::Error> {
        let granted = self
            .shared
            .granted
            .lock()
            .unwrap()
            .iter()
            .any(|subdomain| subdomain == address);
        let Some(key) = self.key.clone() else {
            return Ok(false);
        };
        if !granted || !matches!(*port, 0 | 80 | 443) {
            return Ok(false);
        }
        let forward = Forward {
            connection: self.id,
            handle: session.handle(),
            key,
        };
        self.shared.forwards.send_modify(|forwards| {
            forwards.insert(address.to_string(), forward);
        });
        Ok(true)
    }
}

async fn accept_https(listener: TcpListener, acceptor: TlsAcceptor, shared: Arc<Shared>) {
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            return;
        };
        let (acceptor, shared) = (acceptor.clone(), Arc::clone(&shared));
        tokio::spawn(async move {
            if let Ok(stream) = acceptor.accept(stream).await {
                let _ = visit(stream, &shared).await;
            }
        });
    }
}

/// Reads up to the end of the request head; returns the head and what
/// came after it.
async fn read_head(stream: &mut (impl AsyncRead + Unpin)) -> std::io::Result<(String, Vec<u8>)> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(end) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            let rest = buffer.split_off(end + 4);
            return Ok((String::from_utf8_lossy(&buffer).into_owned(), rest));
        }
        if buffer.len() > 16 << 10 {
            return Err(std::io::Error::other("request head too long"));
        }
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
}

async fn respond(
    stream: &mut (impl AsyncWrite + Unpin),
    status: u16,
    headers: &str,
    body: &str,
) -> std::io::Result<()> {
    let response = format!(
        "HTTP/1.1 {status} Fake\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await?;
    stream.shutdown().await
}

async fn visit(
    mut stream: tokio_rustls::server::TlsStream<TcpStream>,
    shared: &Shared,
) -> std::io::Result<()> {
    let (head, rest) = read_head(&mut stream).await?;
    let mut lines = head.split("\r\n");
    let mut request_line = lines.next().unwrap_or_default().split(' ');
    let method = request_line.next().unwrap_or_default().to_string();
    let path = request_line.next().unwrap_or_default().to_string();
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_string()))
        .collect();
    let host = headers
        .iter()
        .find(|(name, _)| name == "host")
        .map(|(_, value)| value.to_ascii_lowercase())
        .unwrap_or_default();

    if host == DOMAIN {
        let chosen = shared.client_json.lock().unwrap().clone();
        let (status, body) = match path.as_str() {
            "/client.json" => {
                chosen.unwrap_or_else(|| (200, shared.default_client_json().to_string()))
            }
            _ => (404, String::new()),
        };
        return respond(
            &mut stream,
            status,
            "Content-Type: application/json\r\n",
            &body,
        )
        .await;
    }
    let Some(subdomain) = host.strip_suffix(&format!(".{DOMAIN}")) else {
        return respond(&mut stream, 404, "", "").await;
    };
    if !shared.public.load(Ordering::SeqCst) {
        return if method == "GET" {
            let location = format!("Location: {DASHBOARD}/tunnel-auth?rd=https://{host}{path}\r\n");
            respond(&mut stream, 302, &location, "").await
        } else {
            respond(&mut stream, 401, "", "").await
        };
    }
    let forward = shared.forwards.borrow().get(subdomain).cloned();
    let Some(forward) = forward else {
        return respond(&mut stream, 502, "", "tunnel offline").await;
    };
    let channel = forward
        .handle
        .channel_open_forwarded_tcpip(subdomain, 80, VISITOR.0, VISITOR.1)
        .await
        .map_err(std::io::Error::other)?;
    let mut upstream = channel.into_stream();
    // One request per connection, so each is routed on its own; the Host
    // is kept, as intergate's reverse proxy does.
    let mut forwarded = String::new();
    forwarded.push_str(head.split("\r\n").next().unwrap_or_default());
    forwarded.push_str("\r\n");
    for line in head.split("\r\n").skip(1) {
        let name = line.split(':').next().unwrap_or_default().trim();
        if line.is_empty() || name.eq_ignore_ascii_case("connection") {
            continue;
        }
        forwarded.push_str(line);
        forwarded.push_str("\r\n");
    }
    forwarded.push_str("X-Forwarded-Proto: https\r\nConnection: close\r\n\r\n");
    upstream.write_all(forwarded.as_bytes()).await?;
    upstream.write_all(&rest).await?;
    tokio::io::copy_bidirectional(&mut stream, &mut upstream).await?;
    Ok(())
}

/// Waits for `condition`, polling, for up to ten seconds.
pub async fn eventually<F, Fut>(what: &str, mut condition: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let started = Instant::now();
    while !condition().await {
        assert!(started.elapsed() < WAIT, "{what}: not in time");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
