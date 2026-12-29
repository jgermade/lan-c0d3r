//! SSH access to machines: enrollment, host key pinning, detection, key
//! rotation, unenrollment and sleep (STACK.md, security invariant 10).
//!
//! Everything that changes a machine's keys or its `authorized_keys` runs
//! here, one operation at a time per machine.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;

use crate::db::{Db, DbError, unix_now};
use crate::detect::{self, Capabilities, Detected, SleepCommand};
use crate::keys::{self, HostKeys, KeyRole, MachineKey, PinError};
use crate::machines::{Machine, StoreError};
use crate::net::MacAddress;
use crate::remote::{self, QuoteError, RemoteCommand, Script};
use crate::ssh::{self, Session, SshError};

const SCRIPT_TIMEOUT: Duration = Duration::from_secs(30);
const DETECT_TIMEOUT: Duration = Duration::from_secs(90);
const SLEEP_TIMEOUT: Duration = Duration::from_secs(15);
/// `brew install` may update Homebrew and download a few bottles first.
const INSTALL_TIMEOUT: Duration = Duration::from_secs(600);
/// Maximum size kept for one machine's tmux installation log.
const MAX_INSTALL_LOG: usize = 256 * 1024;

/// Prints a machine's host key fingerprint, on macOS and Linux alike.
pub const FINGERPRINT_COMMAND: &str = "ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub";

#[derive(Debug)]
pub enum AccessError {
    /// The machine's host key has not been pinned yet.
    NotPinned,
    Ssh(SshError),
    /// A command or fixed script failed on the machine.
    Remote(String),
    /// The machine cannot do what was asked.
    Unsupported(String),
    Db(DbError),
}

impl std::fmt::Display for AccessError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AccessError::NotPinned => f.write_str("pin the machine's host key first"),
            AccessError::Ssh(SshError::HostKeyChanged { offered }) => write!(
                f,
                "the machine's host key changed (now {}): lan-c0d3r refuses to connect until \
                 the new key is checked and pinned",
                keys::fingerprint(offered)
            ),
            AccessError::Ssh(error) => error.fmt(f),
            AccessError::Remote(message) | AccessError::Unsupported(message) => {
                f.write_str(message)
            }
            AccessError::Db(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for AccessError {}

impl From<SshError> for AccessError {
    fn from(error: SshError) -> Self {
        AccessError::Ssh(error)
    }
}

impl From<DbError> for AccessError {
    fn from(error: DbError) -> Self {
        AccessError::Db(error)
    }
}

impl From<QuoteError> for AccessError {
    fn from(error: QuoteError) -> Self {
        AccessError::Remote(error.to_string())
    }
}

/// Where a machine is in its SSH set-up.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SshState {
    /// No host key pinned yet.
    NeedsHostKey,
    /// The machine showed a host key other than the pinned one: blocked.
    HostKeyChanged,
    /// The machine has not accepted lan-c0d3r' key yet.
    NeedsKey,
    Ready,
}

fn state(host: &HostKeys, key: Option<&MachineKey>) -> SshState {
    match (&host.pinned, &host.offered) {
        (None, _) => SshState::NeedsHostKey,
        (Some(_), Some(_)) => SshState::HostKeyChanged,
        (Some(_), None) if key.is_some_and(|key| key.verified_at.is_some()) => SshState::Ready,
        (Some(_), None) => SshState::NeedsKey,
    }
}

/// Where a machine's tmux installation stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallState {
    Running,
    Succeeded,
    Failed,
}

/// Live state and output of a tmux installation on a machine.
#[derive(Clone, Debug, Serialize)]
pub struct TmuxInstall {
    pub state: InstallState,
    /// Human-readable command run on the machine.
    pub command: String,
    /// Combined stdout and stderr, cleaned of terminal control sequences.
    pub log: String,
    /// True when earlier output was dropped to stay within the memory limit.
    pub truncated: bool,
    /// Concise error message when `state == InstallState::Failed`.
    pub error: Option<String>,
    pub started_at: i64,
    pub finished_at: Option<i64>,
}

/// The SSH side of a machine, for lists.
#[derive(Clone, Debug, Serialize)]
pub struct Summary {
    pub state: SshState,
    pub key_verified_at: Option<i64>,
    pub capabilities: Option<Detected>,
    pub tmux_install: Option<InstallState>,
}

#[derive(Clone, Debug, Serialize)]
pub struct HostKeyView {
    /// Fingerprints.
    pub pinned: Option<String>,
    pub pinned_at: Option<i64>,
    pub offered: Option<String>,
    pub offered_at: Option<i64>,
}

/// Everything the user needs to set up a machine's SSH access.
#[derive(Clone, Debug, Serialize)]
pub struct Enrollment {
    #[serde(flatten)]
    pub summary: Summary,
    /// The public key, with its comment.
    pub public_key: String,
    pub key_fingerprint: String,
    pub key_created_at: i64,
    /// The `authorized_keys` line, when the gateway's address towards the
    /// machine is known.
    pub line: Option<String>,
    /// A command that adds `line`, to run on the machine as its SSH user.
    pub install_command: Option<String>,
    pub gateway_address: Option<String>,
    pub gateway_address_error: Option<String>,
    pub host_key: HostKeyView,
    pub fingerprint_command: &'static str,
}

/// What a rotation did.
#[derive(Clone, Debug, Serialize)]
pub struct Rotation {
    pub removed_lines: u32,
    /// Set when the new key works but the old line could not be removed.
    pub warning: Option<String>,
}

#[derive(Default)]
struct Installs {
    next_id: u64,
    by_machine: HashMap<i64, InstallEntry>,
}

struct InstallEntry {
    run_id: u64,
    state: InstallState,
    command: String,
    log: InstallLog,
    error: Option<String>,
    started_at: i64,
    finished_at: Option<i64>,
    abort: Option<tokio::task::AbortHandle>,
}

impl InstallEntry {
    fn snapshot(&self) -> TmuxInstall {
        TmuxInstall {
            state: self.state,
            command: self.command.clone(),
            log: self.log.text.clone(),
            truncated: self.log.truncated,
            error: self.error.clone(),
            started_at: self.started_at,
            finished_at: self.finished_at,
        }
    }
}

#[derive(Clone)]
pub struct Access {
    db: Db,
    locks: Arc<Mutex<HashMap<i64, Arc<tokio::sync::Mutex<()>>>>>,
    installs: Arc<Mutex<Installs>>,
}

impl Access {
    pub fn new(db: Db) -> Self {
        Access {
            db,
            locks: Arc::default(),
            installs: Arc::default(),
        }
    }

    pub(crate) async fn lock(&self, machine_id: i64) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = Arc::clone(
            self.locks
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .entry(machine_id)
                .or_default(),
        );
        lock.lock_owned().await
    }

    pub async fn summary(&self, machine_id: i64) -> Result<Summary, DbError> {
        let host = self.db.host_keys(machine_id).await?;
        let key = self.db.machine_key(machine_id, KeyRole::Active).await?;
        let tmux_install = self
            .installs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .by_machine
            .get(&machine_id)
            .map(|entry| entry.state);
        Ok(Summary {
            state: state(&host, key.as_ref()),
            key_verified_at: key.and_then(|key| key.verified_at),
            capabilities: self.db.capabilities(machine_id).await?,
            tmux_install,
        })
    }

    /// The latest tmux installation status and log for a machine, if one has
    /// started since the server started.
    pub fn tmux_install(&self, machine_id: i64) -> Option<TmuxInstall> {
        self.installs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .by_machine
            .get(&machine_id)
            .map(InstallEntry::snapshot)
    }

    pub async fn enrollment(&self, machine: &Machine) -> Result<Enrollment, DbError> {
        let key = self.db.ensure_active_key(machine.id).await?;
        let gateway_id = self.db.gateway_id().await?;
        let host = self.db.host_keys(machine.id).await?;
        let (address, address_error) =
            match ssh::gateway_address_for(&machine.host, machine.ssh_port).await {
                Ok(address) => (Some(address), None),
                Err(error) => (None, Some(error)),
            };
        let line = address.map(|address| {
            keys::authorized_keys_line(&key.public, address, &gateway_id, machine.id)
        });
        Ok(Enrollment {
            summary: self.summary(machine.id).await?,
            public_key: format!(
                "{} {}",
                keys::openssh_public(&key.public),
                keys::line_comment(&gateway_id, machine.id)
            ),
            key_fingerprint: keys::fingerprint(&key.public),
            key_created_at: key.created_at,
            install_command: line
                .as_deref()
                .and_then(|line| remote::install_command(line).ok()),
            line,
            gateway_address: address.map(|address| address.to_string()),
            gateway_address_error: address_error,
            host_key: HostKeyView {
                pinned: host.pinned.as_ref().map(keys::fingerprint),
                pinned_at: host.pinned_at,
                offered: host.offered.as_ref().map(keys::fingerprint),
                offered_at: host.offered_at,
            },
            fingerprint_command: FINGERPRINT_COMMAND,
        })
    }

    /// Fetches the host key the machine shows, for the user to check.
    pub async fn scan(&self, machine: &Machine) -> Result<HostKeys, AccessError> {
        let _guard = self.lock(machine.id).await;
        let key = ssh::scan_host_key(&machine.host, machine.ssh_port).await?;
        tracing::info!(machine = machine.name, fingerprint = %keys::fingerprint(&key), "host key fetched");
        Ok(self.db.offer_host_key(machine.id, key).await?)
    }

    /// Pins the fetched host key, if `fingerprint` is the one the user saw.
    pub async fn pin(
        &self,
        machine: &Machine,
        fingerprint: String,
    ) -> Result<Result<HostKeys, PinError>, DbError> {
        let _guard = self.lock(machine.id).await;
        let result = self
            .db
            .pin_offered_host_key(machine.id, fingerprint)
            .await?;
        if let Ok(host) = &result {
            let fingerprint = host.pinned.as_ref().map(keys::fingerprint);
            tracing::info!(machine = machine.name, fingerprint = ?fingerprint, "host key pinned");
        }
        Ok(result)
    }

    pub async fn reset_key(&self, machine: &Machine) -> Result<(), DbError> {
        let _guard = self.lock(machine.id).await;
        let key = self.db.reset_machine_key(machine.id).await?;
        tracing::info!(machine = machine.name, key = %keys::fingerprint(&key.public), "key reset");
        Ok(())
    }

    /// Connects with `key`, refusing any host key but the pinned one. A
    /// changed host key is recorded, which blocks the machine.
    async fn connect_with(
        &self,
        machine: &Machine,
        key: &MachineKey,
    ) -> Result<Session, AccessError> {
        let pinned = self
            .db
            .host_keys(machine.id)
            .await?
            .pinned
            .ok_or(AccessError::NotPinned)?;
        match ssh::connect(
            &machine.host,
            machine.ssh_port,
            &machine.ssh_user,
            &pinned,
            &key.private,
        )
        .await
        {
            Ok(session) => Ok(session),
            Err(SshError::HostKeyChanged { offered }) => {
                tracing::warn!(
                    machine = machine.name,
                    pinned = %keys::fingerprint(&pinned),
                    offered = %keys::fingerprint(&offered),
                    "host key changed: connection refused"
                );
                self.db
                    .offer_host_key(machine.id, (*offered).clone())
                    .await?;
                Err(SshError::HostKeyChanged { offered }.into())
            }
            Err(error) => Err(error.into()),
        }
    }

    /// Connects with the active key. If the machine refuses it but takes a
    /// rotation's next key, that rotation got as far as removing the old
    /// line: it is finished here.
    async fn connect(&self, machine: &Machine) -> Result<(Session, MachineKey), AccessError> {
        let active = self.db.ensure_active_key(machine.id).await?;
        match self.connect_with(machine, &active).await {
            Ok(session) => Ok((session, active)),
            Err(AccessError::Ssh(SshError::KeyRefused)) => {
                if let Some(next) = self.db.machine_key(machine.id, KeyRole::Next).await?
                    && let Ok(session) = self.connect_with(machine, &next).await
                {
                    tracing::info!(
                        machine = machine.name,
                        "finishing an interrupted key rotation"
                    );
                    self.db.promote_next_key(machine.id).await?;
                    let active = self
                        .db
                        .machine_key(machine.id, KeyRole::Active)
                        .await?
                        .ok_or_else(|| DbError::Corrupt("the promoted key is missing".into()))?;
                    return Ok((session, active));
                }
                Err(SshError::KeyRefused.into())
            }
            Err(error) => Err(error),
        }
    }

    /// Runs `REMOVE_AUTHORIZED_KEYS` and returns how many lines went.
    async fn prune(
        &self,
        session: &Session,
        drop: &str,
        mark: &str,
        keep: &str,
    ) -> Result<u32, AccessError> {
        let script = Script::new(remote::REMOVE_AUTHORIZED_KEYS, &[drop, mark, keep])?;
        let output = session.run_script(&script, SCRIPT_TIMEOUT).await?;
        if !output.success() {
            return Err(AccessError::Remote(format!(
                "could not edit authorized_keys: {}",
                output.stderr_summary()
            )));
        }
        remote::reported(&output.stdout_text(), "removed")
            .and_then(|removed| removed.parse().ok())
            .ok_or_else(|| AccessError::Remote("editing authorized_keys reported nothing".into()))
    }

    /// Records that `key` works. The first time, also removes this
    /// machine's lines left from older keys, such as after a reset.
    async fn verified(
        &self,
        machine: &Machine,
        session: &Session,
        key: &MachineKey,
    ) -> Result<(), AccessError> {
        if key.verified_at.is_some() {
            return Ok(());
        }
        self.db.mark_key_verified(key.id).await?;
        tracing::info!(machine = machine.name, key = %keys::fingerprint(&key.public), "key accepted");
        let mark = keys::line_comment(&self.db.gateway_id().await?, machine.id);
        match self
            .prune(session, "", &mark, &keys::key_blob(&key.public))
            .await
        {
            Ok(0) => {}
            Ok(removed) => tracing::info!(machine = machine.name, removed, "old lines removed"),
            Err(error) => {
                tracing::warn!(machine = machine.name, %error, "could not remove old lines")
            }
        }
        Ok(())
    }

    /// One explicitly requested, password-authenticated enrollment. The
    /// form's pinned fingerprint must still match. Only the gateway's
    /// existing restricted key is installed.
    pub(crate) async fn enroll_password(
        &self,
        machine: &Machine,
        fingerprint: &str,
        windows: bool,
        password: String,
    ) -> Result<(), AccessError> {
        let _guard = tokio::time::timeout(Duration::from_secs(5), self.lock(machine.id))
            .await
            .map_err(|_| {
                AccessError::Unsupported(
                    "Another SSH operation is running. Try again when it finishes.".into(),
                )
            })?;
        let host = self.db.host_keys(machine.id).await?;
        let pinned = host.pinned.ok_or(AccessError::NotPinned)?;
        if host.offered.is_some() || keys::fingerprint(&pinned) != fingerprint {
            return Err(AccessError::Unsupported(
                "Verify the current host key before automatic setup.".into(),
            ));
        }
        let key = self.db.ensure_active_key(machine.id).await?;
        let gateway_id = self.db.gateway_id().await?;
        let session = match ssh::connect_password(
            &machine.host,
            machine.ssh_port,
            &machine.ssh_user,
            &pinned,
            password,
        )
        .await
        {
            Ok(session) => session,
            Err(SshError::HostKeyChanged { offered }) => {
                self.db
                    .offer_host_key(machine.id, (*offered).clone())
                    .await?;
                return Err(SshError::HostKeyChanged { offered }.into());
            }
            Err(error) => return Err(error.into()),
        };
        let line =
            keys::authorized_keys_line(&key.public, session.local_address, &gateway_id, machine.id);
        // Password login has no broader purpose. Neither branch installs
        // software, changes sshd configuration, escalates privileges or
        // accepts a user-supplied command/path.
        let result = if windows {
            session
                .exec(
                    &crate::windows::enroll_key(),
                    Some(&crate::windows::enrollment_input(&line)),
                    SCRIPT_TIMEOUT,
                )
                .await
        } else {
            session
                .run_script(
                    &Script::new(remote::ENROLL_AUTHORIZED_KEY, &[&line])?,
                    SCRIPT_TIMEOUT,
                )
                .await
        };
        session.close().await;
        // Never expose remote stderr from the password-authenticated channel.
        if !result.is_ok_and(|output| {
            output.success()
                && !output.truncated
                && matches!(
                    remote::reported(&output.stdout_text(), "added"),
                    Some("0" | "1")
                )
        }) {
            return Err(AccessError::Remote(
                "Could not install the restricted SSH key. Check the target OS and authorized_keys permissions (use a standard Windows account), or use manual setup.".into(),
            ));
        }
        // Prove the normal pinned, key-only connection works before marking it
        // ready. Never retry a password or remove an old key before this.
        let verified = self.connect_with(machine, &key).await?;
        if windows {
            self.db.mark_key_verified(key.id).await?;
        } else {
            self.verified(machine, &verified, &key).await?;
        }
        verified.close().await;
        Ok(())
    }

    /// Connects, and detects what the machine has.
    pub async fn detect(&self, machine: &Machine) -> Result<Detected, AccessError> {
        self.detect_with_banner(machine, None).await
    }

    pub(crate) async fn detect_with_banner(
        &self,
        machine: &Machine,
        banner: Option<&str>,
    ) -> Result<Detected, AccessError> {
        let _guard = self.lock(machine.id).await;
        // A banner only selects the probe. Authentication and pinning are unchanged.
        let windows = banner.is_some_and(|s| s.contains("OpenSSH_for_Windows"))
            || self
                .db
                .capabilities(machine.id)
                .await?
                .is_some_and(|d| d.capabilities.os == "windows");
        let (session, key) = self.connect(machine).await?;
        let result = async {
            if !windows {
                let script=Script::new(detect::SCRIPT,&[])?;
                if let Ok(output)=session.run_script(&script, DETECT_TIMEOUT).await
                    && let Ok(caps)=detect::parse(&output.stdout_text()) {
                    self.verified(machine,&session,&key).await?;
                    return Ok(caps)
                }
            }
            let output=session.exec(&crate::windows::probe(),Some(crate::windows::PROBE.as_bytes()),DETECT_TIMEOUT).await?;
            let caps=detect::parse(&output.stdout_text()).ok()
                .filter(|caps|caps.os=="windows" && output.success() && !output.truncated)
                .ok_or_else(||AccessError::Remote("Could not detect the operating system. Check the SSH shell and PowerShell availability.".into()))?;
            // Windows key files have different ACLs. Never run the POSIX cleanup script here.
            if key.verified_at.is_none(){self.db.mark_key_verified(key.id).await?;}
            Ok::<_, AccessError>(caps)
        }
        .await;
        session.close().await;
        let capabilities = result?;
        self.db
            .store_capabilities(machine.id, &capabilities)
            .await?;
        if let Some(mac) = capabilities
            .mac
            .as_deref()
            .and_then(|value| value.parse::<MacAddress>().ok())
            && self.db.set_machine_mac_if_empty(machine.id, mac).await?
        {
            tracing::info!(machine = machine.name, %mac, "MAC address discovered over SSH");
        }
        tracing::info!(
            machine = machine.name,
            os = capabilities.os,
            arch = capabilities.arch,
            "capabilities detected"
        );
        Ok(self
            .db
            .capabilities(machine.id)
            .await?
            .ok_or_else(|| DbError::Corrupt("the stored capabilities are missing".into()))?)
    }

    /// Replaces the machine's key: adds the new key's line with the old
    /// key, checks that the new key works, then removes the old line with
    /// the new key. Until the new key works, the old one stays.
    pub async fn rotate(&self, machine: &Machine) -> Result<Rotation, AccessError> {
        let _guard = self.lock(machine.id).await;
        let (old_session, old_key) = self.connect(machine).await?;
        let result = self.rotate_with(machine, &old_session, &old_key).await;
        old_session.close().await;
        result
    }

    async fn rotate_with(
        &self,
        machine: &Machine,
        old_session: &Session,
        old_key: &MachineKey,
    ) -> Result<Rotation, AccessError> {
        let mark = keys::line_comment(&self.db.gateway_id().await?, machine.id);
        let next = self.db.create_next_key(machine.id).await?;
        let (old_blob, next_blob) = (
            keys::key_blob(&old_key.public),
            keys::key_blob(&next.public),
        );
        let line = keys::authorized_keys_line(
            &next.public,
            old_session.local_address,
            &self.db.gateway_id().await?,
            machine.id,
        );

        let added = async {
            let output = old_session
                .run_script(
                    &Script::new(remote::ADD_AUTHORIZED_KEY, &[&line])?,
                    SCRIPT_TIMEOUT,
                )
                .await?;
            if output.success() {
                Ok(())
            } else {
                Err(AccessError::Remote(format!(
                    "could not add the new key's line: {}",
                    output.stderr_summary()
                )))
            }
        }
        .await;
        if let Err(error) = added {
            self.db.discard_next_key(machine.id).await?;
            return Err(error);
        }

        let new_session = match self.connect_with(machine, &next).await {
            Ok(session) => session,
            Err(error) => {
                if let Err(cleanup) = self.prune(old_session, &next_blob, "", &old_blob).await {
                    tracing::warn!(machine = machine.name, error = %cleanup, "could not take the new line back out");
                }
                self.db.discard_next_key(machine.id).await?;
                return Err(AccessError::Remote(format!(
                    "the new key did not work, so the old one stays: {error}"
                )));
            }
        };
        self.db.promote_next_key(machine.id).await?;
        tracing::info!(
            machine = machine.name,
            old = %keys::fingerprint(&old_key.public),
            new = %keys::fingerprint(&next.public),
            "key rotated"
        );

        let removed = self.prune(&new_session, &old_blob, &mark, &next_blob).await;
        new_session.close().await;
        Ok(match removed {
            Ok(removed_lines) => Rotation {
                removed_lines,
                warning: None,
            },
            Err(error) => {
                tracing::warn!(machine = machine.name, %error, "the old line is still there");
                Rotation {
                    removed_lines: 0,
                    warning: Some(format!(
                        "the new key works, but the old line ({}) could not be removed: {error}",
                        keys::fingerprint(&old_key.public)
                    )),
                }
            }
        })
    }

    /// Deletes a machine. With `remove_lines`, first removes lan-c0d3r'
    /// lines from its `authorized_keys`; if that fails, nothing is deleted.
    pub async fn delete(&self, machine: &Machine, remove_lines: bool) -> Result<bool, AccessError> {
        let _guard = self.lock(machine.id).await;
        if remove_lines {
            let (session, key) = self.connect(machine).await?;
            let mark = keys::line_comment(&self.db.gateway_id().await?, machine.id);
            let removed = self
                .prune(&session, &keys::key_blob(&key.public), &mark, "")
                .await;
            session.close().await;
            tracing::info!(machine = machine.name, removed = removed?, "lines removed");
        }
        let deleted = self
            .db
            .delete_machine(machine.id)
            .await
            .map_err(|error| match error {
                StoreError::Db(error) => AccessError::Db(error),
                other => AccessError::Remote(other.to_string()),
            })?;
        if deleted
            && let Some(entry) = self
                .installs
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .by_machine
                .remove(&machine.id)
            && let Some(abort) = entry.abort
        {
            abort.abort();
        }
        Ok(deleted)
    }

    /// An authenticated connection for work that does not touch keys, such
    /// as tmux sessions. The machine's lock is held only while connecting,
    /// so a long-lived terminal does not block rotation.
    pub async fn session(&self, machine: &Machine) -> Result<Session, AccessError> {
        let _guard = self.lock(machine.id).await;
        let (session, key) = self.connect(machine).await?;
        if let Err(error) = self.verified(machine, &session, &key).await {
            session.close().await;
            return Err(error);
        }
        Ok(session)
    }

    /// Explicit install, as the already verified Windows SSH user. Download
    /// and authenticate the exact gateway release before any remote write.
    pub async fn install_windows_helper(&self, machine: &Machine) -> Result<(), AccessError> {
        let _guard = self.lock(machine.id).await;
        let detected = self.db.capabilities(machine.id).await?.ok_or_else(|| {
            AccessError::Unsupported("Test and detect the Windows machine first.".into())
        })?;
        if detected.capabilities.os != "windows"
            || matches!(machine.host.as_str(), "127.0.0.1" | "::1")
        {
            return Err(AccessError::Unsupported(
                "The session helper is for native Windows targets only.".into(),
            ));
        }
        let (session, key) = self.connect(machine).await?;
        let result = async {
            if key.verified_at.is_none() {
                return Err(AccessError::Unsupported("Test the Windows SSH key first.".into()));
            }
            // Revalidate the actual target and architecture under the pinned
            // key; a stale cached tool list cannot pick an arbitrary asset.
            let probe = |output: ssh::Output| {
                detect::parse(&output.stdout_text()).ok()
                    .filter(|caps| caps.os == "windows" && output.success() && !output.truncated)
                    .ok_or_else(|| AccessError::Remote("Could not verify the Windows target.".into()))
            };
            let output = session.exec(&crate::windows::probe(), Some(crate::windows::PROBE.as_bytes()), DETECT_TIMEOUT).await?;
            let caps = probe(output)?;
            let payload = crate::windows_helper::verified_payload(&caps.arch).await?;
            let output = session.exec(&crate::windows::install_helper(), Some(&payload), Duration::from_secs(90)).await?;
            if !output.success() || output.truncated || !output.stdout_text().lines().any(|line| line.trim() == "installed=yes") {
                return Err(AccessError::Remote("Windows could not install the verified helper. Check the user-local directory permissions; close any running managed helper and retry.".into()));
            }
            let output = session.exec(&crate::windows::probe(), Some(crate::windows::PROBE.as_bytes()), DETECT_TIMEOUT).await?;
            let installed = probe(output)?;
            if !installed.windows_managed_helper || !installed.windows_opencode_helper || !installed.windows_copilot_helper {
                return Err(AccessError::Remote("The helper was copied, but Windows could not detect the new executable. Check now before retrying.".into()));
            }
            self.db.store_capabilities(machine.id, &installed).await?;
            tracing::info!(machine = machine.name, "installed verified Windows session helper");
            Ok(())
        }.await;
        session.close().await;
        result
    }

    /// Where detection found tmux on the machine.
    pub async fn tmux_path(&self, machine: &Machine) -> Result<String, AccessError> {
        Ok(self.tmux_and_capabilities(machine).await?.0)
    }

    /// Where detection found tmux, with the rest of what it found.
    pub async fn tmux_and_capabilities(
        &self,
        machine: &Machine,
    ) -> Result<(String, Capabilities), AccessError> {
        let detected = self.db.capabilities(machine.id).await?.ok_or_else(|| {
            AccessError::Unsupported(
                "detect the machine first: lan-c0d3r looks for tmux then".into(),
            )
        })?;
        let tmux = detected
            .capabilities
            .tools
            .tmux
            .as_ref()
            .map(|tool| tool.path.clone())
            .ok_or_else(|| {
                AccessError::Unsupported(
                    "tmux was not found on this machine: install it (see docs/machine-setup.md), \
                     then detect again"
                        .into(),
                )
            })?;
        Ok((tmux, detected.capabilities))
    }

    /// Starts installing tmux with the machine's own Homebrew, as the
    /// machine's SSH user, streaming output into an in-memory log buffer and
    /// detecting again once it finishes. Never with sudo: without Homebrew,
    /// the user installs tmux by hand. If an install is already running for
    /// this machine, returns its current snapshot without starting another.
    pub async fn start_install_tmux(&self, machine: &Machine) -> Result<TmuxInstall, AccessError> {
        let detected = self.db.capabilities(machine.id).await?.ok_or_else(|| {
            AccessError::Unsupported(
                "test the connection first: lan-c0d3r looks for Homebrew then".into(),
            )
        })?;
        let brew = detected.capabilities.tools.brew.ok_or_else(|| {
            AccessError::Unsupported(
                "Homebrew was not found on this machine: install tmux by hand (see \
                 docs/machine-setup.md), then test the connection again"
                    .into(),
            )
        })?;
        let command = brew_install(&brew.path, "tmux")?;
        let display_command = format!("{} install tmux", brew.path);

        let (run_id, snapshot) = {
            let mut installs = self
                .installs
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(existing) = installs.by_machine.get(&machine.id)
                && existing.state == InstallState::Running
            {
                return Ok(existing.snapshot());
            }
            installs.next_id += 1;
            let run_id = installs.next_id;
            let entry = InstallEntry {
                run_id,
                state: InstallState::Running,
                command: display_command,
                log: InstallLog::new(MAX_INSTALL_LOG),
                error: None,
                started_at: unix_now(),
                finished_at: None,
                abort: None,
            };
            let snapshot = entry.snapshot();
            installs.by_machine.insert(machine.id, entry);
            (run_id, snapshot)
        };

        let access = self.clone();
        let target = machine.clone();
        let handle = tokio::spawn(async move {
            access.run_install_tmux(target, run_id, command).await;
        });
        let mut installs = self
            .installs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(entry) = installs.by_machine.get_mut(&machine.id)
            && entry.run_id == run_id
        {
            entry.abort = Some(handle.abort_handle());
        } else {
            handle.abort();
        }
        Ok(snapshot)
    }

    async fn run_install_tmux(&self, machine: Machine, run_id: u64, command: RemoteCommand) {
        let session = match self.session(&machine).await {
            Ok(session) => session,
            Err(error) => {
                let message = error.to_string();
                self.append_install_line(machine.id, run_id, &format!("Error: {message}\n"));
                self.finish_install(machine.id, run_id, InstallState::Failed, Some(message));
                return;
            }
        };
        let result = session
            .exec_streaming(&command, None, INSTALL_TIMEOUT, |_, chunk| {
                self.append_install_bytes(machine.id, run_id, chunk);
            })
            .await;
        session.close().await;

        let output = match result {
            Ok(output) => output,
            Err(error) => {
                let message = error.to_string();
                self.append_install_line(machine.id, run_id, &format!("\nError: {message}\n"));
                self.finish_install(machine.id, run_id, InstallState::Failed, Some(message));
                return;
            }
        };
        if !output.success() {
            let message = format!(
                "brew install tmux failed: {}. Homebrew installs only as the user that owns it; \
                 otherwise install tmux by hand",
                brew_error(&output.stderr)
            );
            self.finish_install(machine.id, run_id, InstallState::Failed, Some(message));
            return;
        }
        tracing::info!(machine = machine.name, "tmux installed with Homebrew");
        self.append_install_line(machine.id, run_id, "\n==> Detecting installed tools...\n");
        match self.detect(&machine).await {
            Ok(detected) => {
                let note = match &detected.capabilities.tools.tmux {
                    Some(tmux) => format!("Found tmux at {}\n", tmux.path),
                    None => "tmux was still not found after installation.\n".into(),
                };
                self.append_install_line(machine.id, run_id, &note);
                self.finish_install(machine.id, run_id, InstallState::Succeeded, None);
            }
            Err(error) => {
                let message = error.to_string();
                self.append_install_line(
                    machine.id,
                    run_id,
                    &format!("Detection failed: {message}\n"),
                );
                self.finish_install(machine.id, run_id, InstallState::Failed, Some(message));
            }
        }
    }

    fn append_install_bytes(&self, machine_id: i64, run_id: u64, bytes: &[u8]) {
        let mut installs = self
            .installs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(entry) = installs.by_machine.get_mut(&machine_id)
            && entry.run_id == run_id
        {
            entry.log.push_bytes(bytes);
        }
    }

    fn append_install_line(&self, machine_id: i64, run_id: u64, text: &str) {
        self.append_install_bytes(machine_id, run_id, text.as_bytes());
    }

    fn finish_install(
        &self,
        machine_id: i64,
        run_id: u64,
        state: InstallState,
        error: Option<String>,
    ) {
        let mut installs = self
            .installs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(entry) = installs.by_machine.get_mut(&machine_id)
            && entry.run_id == run_id
        {
            entry.log.flush_utf8();
            entry.state = state;
            entry.error = error;
            entry.finished_at = Some(unix_now());
            entry.abort = None;
        }
    }

    /// Puts the machine to sleep the way detection found.
    /// Copies the reviewed `x11vnc` systemd setup script to the machine's
    /// `~/.local/share/lan-c0d3r/setup-x11vnc.sh` (mode `0600`, refusing symlinks).
    /// Returns the absolute path reported by the machine. Never executes it.
    pub async fn stage_x11vnc_script(&self, machine: &Machine) -> Result<String, AccessError> {
        let _guard = self.lock(machine.id).await;
        let (session, key) = self.connect(machine).await?;
        let result = async {
            self.verified(machine, &session, &key).await?;
            let output = session
                .run_script(
                    &Script::new(remote::STAGE_X11VNC_SCRIPT, &[])?,
                    DETECT_TIMEOUT,
                )
                .await?;
            if !output.success() {
                let message = output.stderr_summary();
                let message = message.trim();
                return Err(AccessError::Remote(if message.is_empty() {
                    "could not write the setup script on the machine".into()
                } else {
                    message.to_string()
                }));
            }
            let stdout = output.stdout_text();
            Ok(remote::reported(&stdout, "path")
                .map(str::to_string)
                .unwrap_or_else(|| remote::SETUP_X11VNC_PATH.to_string()))
        }
        .await;
        session.close().await;
        let path = result?;
        tracing::info!(machine = machine.name, %path, "staged x11vnc setup script");
        Ok(path)
    }

    /// Creates and enables `~/.config/systemd/user/wayvnc.service` on the machine
    /// (no `sudo`, refusing symlinks). Returns the unit path reported by the machine.
    pub async fn enable_wayvnc_service(&self, machine: &Machine) -> Result<String, AccessError> {
        let _guard = self.lock(machine.id).await;
        let (session, key) = self.connect(machine).await?;
        let result = async {
            self.verified(machine, &session, &key).await?;
            let output = session
                .run_script(
                    &Script::new(remote::ENABLE_WAYVNC_SERVICE_SCRIPT, &[])?,
                    DETECT_TIMEOUT,
                )
                .await?;
            if !output.success() {
                let message = output.stderr_summary();
                let message = message.trim();
                return Err(AccessError::Remote(if message.is_empty() {
                    "could not enable wayvnc.service on the machine".into()
                } else {
                    message.to_string()
                }));
            }
            let stdout = output.stdout_text();
            Ok(remote::reported(&stdout, "path")
                .map(str::to_string)
                .unwrap_or_else(|| "~/.config/systemd/user/wayvnc.service".to_string()))
        }
        .await;
        session.close().await;
        let path = result?;
        tracing::info!(machine = machine.name, %path, "enabled wayvnc user service");
        Ok(path)
    }

    pub async fn sleep(&self, machine: &Machine) -> Result<(), AccessError> {
        let _guard = self.lock(machine.id).await;
        let sleep = self
            .db
            .capabilities(machine.id)
            .await?
            .and_then(|detected| detected.capabilities.sleep);
        let command = match sleep {
            Some(SleepCommand::Pmset { pmset }) => {
                RemoteCommand::found_program(&pmset)?.flag("sleepnow")
            }
            Some(SleepCommand::SudoSystemctl { sudo, systemctl }) => {
                RemoteCommand::found_program(&sudo)?
                    .flag("-n")
                    .arg(&systemctl)?
                    .flag("suspend")
            }
            None => {
                return Err(AccessError::Unsupported(
                    "lan-c0d3r knows no way to put this machine to sleep: on Linux, allow \
                     `systemctl suspend` in sudoers (see docs/machine-setup.md), then detect again"
                        .into(),
                ));
            }
        };
        let (session, _) = self.connect(machine).await?;
        let result = session.exec(&command, None, SLEEP_TIMEOUT).await;
        session.close().await;
        match result {
            Ok(output) if output.success() || output.status.is_none() => {}
            Ok(output) => {
                return Err(AccessError::Remote(format!(
                    "the sleep command failed: {}",
                    output.stderr_summary()
                )));
            }
            // The machine may fall asleep before the command reports back.
            Err(error) => {
                tracing::info!(machine = machine.name, %error, "connection ended while going to sleep")
            }
        }
        tracing::info!(machine = machine.name, "sent to sleep");
        Ok(())
    }
}

/// `brew install <formula>`, with a formula named in this crate's code, run
/// with no questions asked and no hints printed.
fn brew_install(brew: &str, formula: &'static str) -> Result<RemoteCommand, QuoteError> {
    Ok(RemoteCommand::program("/usr/bin/env")
        .flag("NONINTERACTIVE=1")
        .flag("HOMEBREW_NO_ENV_HINTS=1")
        .flag("HOMEBREW_NO_COLOR=1")
        .arg(brew)?
        .flag("install")
        .flag(formula))
}

/// What went wrong, from Homebrew's standard error: its `Error:` lines, else
/// its last lines, made printable.
fn brew_error(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let errors: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|line| line.starts_with("Error:"))
        .collect();
    let chosen = if errors.is_empty() {
        &lines[lines.len().saturating_sub(3)..]
    } else {
        &errors[..errors.len().min(3)]
    };
    let summary: String = chosen
        .join("; ")
        .chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .take(300)
        .collect();
    if summary.is_empty() {
        "it printed no error".into()
    } else {
        summary
    }
}

/// Streaming, bounded plain-text log buffer for a remote command.
///
/// Handles arbitrary UTF-8 chunk boundaries, strips ANSI CSI/OSC escape
/// sequences, turns `\r\n` into `\n`, lets bare `\r` overwrite the current
/// line (progress bars), and drops the oldest lines when exceeding `max_bytes`.
struct InstallLog {
    text: String,
    truncated: bool,
    max_bytes: usize,
    utf8_buf: Vec<u8>,
    ansi: AnsiState,
    pending_cr: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AnsiState {
    Normal,
    Esc,
    Csi,
    Osc,
    OscEsc,
}

impl InstallLog {
    fn new(max_bytes: usize) -> Self {
        InstallLog {
            text: String::new(),
            truncated: false,
            max_bytes,
            utf8_buf: Vec::new(),
            ansi: AnsiState::Normal,
            pending_cr: false,
        }
    }

    fn push_bytes(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let owned;
        let mut slice = if self.utf8_buf.is_empty() {
            bytes
        } else {
            owned = [self.utf8_buf.as_slice(), bytes].concat();
            self.utf8_buf.clear();
            owned.as_slice()
        };
        while !slice.is_empty() {
            match std::str::from_utf8(slice) {
                Ok(valid) => {
                    self.push_str(valid);
                    break;
                }
                Err(error) => {
                    let valid_up_to = error.valid_up_to();
                    if valid_up_to > 0 {
                        // Safe: `from_utf8` verified the prefix up to `valid_up_to`.
                        let valid = std::str::from_utf8(&slice[..valid_up_to]).expect("valid utf8");
                        self.push_str(valid);
                    }
                    match error.error_len() {
                        Some(bad_len) => {
                            self.push_char('\u{FFFD}');
                            slice = &slice[valid_up_to + bad_len..];
                        }
                        None => {
                            self.utf8_buf.extend_from_slice(&slice[valid_up_to..]);
                            break;
                        }
                    }
                }
            }
        }
    }

    fn flush_utf8(&mut self) {
        if !self.utf8_buf.is_empty() {
            self.utf8_buf.clear();
            self.push_char('\u{FFFD}');
        }
    }

    fn push_str(&mut self, text: &str) {
        for ch in text.chars() {
            self.push_char(ch);
        }
        self.trim();
    }

    fn push_char(&mut self, ch: char) {
        match self.ansi {
            AnsiState::Normal => match ch {
                '\x1b' => self.ansi = AnsiState::Esc,
                '\r' => self.pending_cr = true,
                '\n' => {
                    self.pending_cr = false;
                    self.text.push('\n');
                }
                '\t' => {
                    self.apply_cr();
                    self.text.push('\t');
                }
                c if !c.is_control() => {
                    self.apply_cr();
                    self.text.push(c);
                }
                _ => {}
            },
            AnsiState::Esc => match ch {
                '[' => self.ansi = AnsiState::Csi,
                ']' => self.ansi = AnsiState::Osc,
                _ => self.ansi = AnsiState::Normal,
            },
            AnsiState::Csi => {
                if ('@'..='~').contains(&ch) {
                    self.ansi = AnsiState::Normal;
                }
            }
            AnsiState::Osc => match ch {
                '\x07' => self.ansi = AnsiState::Normal,
                '\x1b' => self.ansi = AnsiState::OscEsc,
                _ => {}
            },
            AnsiState::OscEsc => match ch {
                '\\' | '\x07' => self.ansi = AnsiState::Normal,
                _ => self.ansi = AnsiState::Osc,
            },
        }
    }

    fn apply_cr(&mut self) {
        if self.pending_cr {
            self.pending_cr = false;
            let line_start = self.text.rfind('\n').map_or(0, |index| index + 1);
            self.text.truncate(line_start);
        }
    }

    fn trim(&mut self) {
        if self.text.len() <= self.max_bytes {
            return;
        }
        self.truncated = true;
        let mut cut = self.text.len() - self.max_bytes;
        while cut < self.text.len() && !self.text.is_char_boundary(cut) {
            cut += 1;
        }
        if let Some(newline) = self.text[cut..].find('\n') {
            let after_line = cut + newline + 1;
            if after_line < self.text.len() {
                cut = after_line;
            }
        }
        self.text.drain(..cut);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brew_install_is_a_fixed_command_with_a_quoted_path() {
        assert_eq!(
            brew_install("/home/linuxbrew/.linuxbrew/bin/brew", "tmux")
                .unwrap()
                .as_str(),
            "/usr/bin/env NONINTERACTIVE=1 HOMEBREW_NO_ENV_HINTS=1 HOMEBREW_NO_COLOR=1 \
             '/home/linuxbrew/.linuxbrew/bin/brew' install tmux"
        );
        assert_eq!(
            brew_install("/x/it's/brew", "tmux").unwrap().as_str(),
            "/usr/bin/env NONINTERACTIVE=1 HOMEBREW_NO_ENV_HINTS=1 HOMEBREW_NO_COLOR=1 \
             '/x/it'\\''s/brew' install tmux"
        );
        assert!(brew_install("/x/brew\n", "tmux").is_err());
    }

    #[test]
    fn brew_errors_are_its_error_lines_else_its_last_lines() {
        assert_eq!(
            brew_error(
                b"==> Fetching tmux\nWarning: slow\nError: tmux: no bottle\n\nError: \x1b[31mtwo\n"
            ),
            "Error: tmux: no bottle; Error: ?[31mtwo"
        );
        assert_eq!(brew_error(b"a\nb\n\nc\nd\n"), "b; c; d");
        assert_eq!(brew_error(b""), "it printed no error");
    }

    #[test]
    fn install_log_cleans_utf8_ansi_cr_and_bounds_size() {
        let mut log = InstallLog::new(1024);
        // Multi-byte UTF-8 emoji split across chunks.
        let beer = "🍺 tmux\r\n".as_bytes();
        log.push_bytes(&beer[..2]);
        log.push_bytes(&beer[2..]);
        // Bare CR overwrites the current line (progress bar); split CRLF stays newline.
        log.push_bytes(b"10%\r50%\r100%\r");
        log.push_bytes(b"\n");
        // ANSI CSI and OSC sequences split across chunks are stripped.
        log.push_bytes(b"\x1b[32m==> Pouring\x1b[0");
        log.push_bytes(b"m tmux\x1b]0;title\x07\x08!\n");
        log.flush_utf8();
        assert_eq!(log.text, "🍺 tmux\n100%\n==> Pouring tmux!\n");
        assert!(!log.truncated);

        // Bounding drops oldest lines cleanly on a line boundary.
        let mut small = InstallLog::new(20);
        small.push_bytes(b"line one\nline two\nline three\n");
        assert!(small.truncated);
        assert!(small.text.len() <= 20);
        assert_eq!(small.text, "line three\n");
    }

    #[test]
    fn states_follow_the_host_key_then_the_key() {
        let key = keys::generate();
        let host_key = keys::generate().public_key().clone();
        let mut machine_key = MachineKey {
            id: 1,
            machine_id: 1,
            role: KeyRole::Active,
            public: key.public_key().clone(),
            private: key,
            created_at: 0,
            verified_at: None,
        };
        let mut host = HostKeys::default();
        assert_eq!(state(&host, Some(&machine_key)), SshState::NeedsHostKey);
        host.offered = Some(host_key.clone());
        assert_eq!(state(&host, Some(&machine_key)), SshState::NeedsHostKey);
        host.pinned = host.offered.take();
        assert_eq!(state(&host, Some(&machine_key)), SshState::NeedsKey);
        assert_eq!(state(&host, None), SshState::NeedsKey);
        machine_key.verified_at = Some(1);
        assert_eq!(state(&host, Some(&machine_key)), SshState::Ready);
        host.offered = Some(keys::generate().public_key().clone());
        assert_eq!(state(&host, Some(&machine_key)), SshState::HostKeyChanged);
    }
}
