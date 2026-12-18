//! SSH access to machines: enrollment, host key pinning, detection, key
//! rotation, unenrollment and sleep (STACK.md, security invariant 10).
//!
//! Everything that changes a machine's keys or its `authorized_keys` runs
//! here, one operation at a time per machine.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;

use crate::db::{Db, DbError};
use crate::detect::{self, Capabilities, Detected, SleepCommand};
use crate::keys::{self, HostKeys, KeyRole, MachineKey, PinError};
use crate::machines::{Machine, StoreError};
use crate::remote::{self, QuoteError, RemoteCommand, Script};
use crate::ssh::{self, Session, SshError};

const SCRIPT_TIMEOUT: Duration = Duration::from_secs(30);
const DETECT_TIMEOUT: Duration = Duration::from_secs(90);
const SLEEP_TIMEOUT: Duration = Duration::from_secs(15);
/// `brew install` may update Homebrew and download a few bottles first.
const INSTALL_TIMEOUT: Duration = Duration::from_secs(600);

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
                "the machine's host key changed (now {}): lan-coders refuses to connect until \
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
    /// The machine has not accepted lan-coders' key yet.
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

/// The SSH side of a machine, for lists.
#[derive(Clone, Debug, Serialize)]
pub struct Summary {
    pub state: SshState,
    pub key_verified_at: Option<i64>,
    pub capabilities: Option<Detected>,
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

#[derive(Clone)]
pub struct Access {
    db: Db,
    locks: Arc<Mutex<HashMap<i64, Arc<tokio::sync::Mutex<()>>>>>,
}

impl Access {
    pub fn new(db: Db) -> Self {
        Access {
            db,
            locks: Arc::default(),
        }
    }

    async fn lock(&self, machine_id: i64) -> tokio::sync::OwnedMutexGuard<()> {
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
        Ok(Summary {
            state: state(&host, key.as_ref()),
            key_verified_at: key.and_then(|key| key.verified_at),
            capabilities: self.db.capabilities(machine_id).await?,
        })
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

    /// Connects, and detects what the machine has.
    pub async fn detect(&self, machine: &Machine) -> Result<Detected, AccessError> {
        let _guard = self.lock(machine.id).await;
        let (session, key) = self.connect(machine).await?;
        let result = async {
            self.verified(machine, &session, &key).await?;
            let output = session
                .run_script(&Script::new(detect::SCRIPT, &[])?, DETECT_TIMEOUT)
                .await?;
            detect::parse(&output.stdout_text())
                .map_err(|error| AccessError::Remote(error.to_string()))
        }
        .await;
        session.close().await;
        let capabilities = result?;
        self.db
            .store_capabilities(machine.id, &capabilities)
            .await?;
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

    /// Deletes a machine. With `remove_lines`, first removes lan-coders'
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
        self.db
            .delete_machine(machine.id)
            .await
            .map_err(|error| match error {
                StoreError::Db(error) => AccessError::Db(error),
                other => AccessError::Remote(other.to_string()),
            })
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
                "detect the machine first: lan-coders looks for tmux then".into(),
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

    /// Installs tmux with the machine's own Homebrew, as the machine's SSH
    /// user, then detects again. Never with sudo: without Homebrew, the user
    /// installs tmux by hand. The machine's lock is held only while
    /// connecting and while detecting, not for the install's minutes.
    pub async fn install_tmux(&self, machine: &Machine) -> Result<Detected, AccessError> {
        let detected = self.db.capabilities(machine.id).await?.ok_or_else(|| {
            AccessError::Unsupported(
                "test the connection first: lan-coders looks for Homebrew then".into(),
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
        let session = self.session(machine).await?;
        let result = session.exec(&command, None, INSTALL_TIMEOUT).await;
        session.close().await;
        let output = result?;
        if !output.success() {
            return Err(AccessError::Remote(format!(
                "brew install tmux failed: {}. Homebrew installs only as the user that owns it; \
                 otherwise install tmux by hand",
                brew_error(&output.stderr)
            )));
        }
        tracing::info!(machine = machine.name, "tmux installed with Homebrew");
        self.detect(machine).await
    }

    /// Puts the machine to sleep the way detection found.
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
                    "lan-coders knows no way to put this machine to sleep: on Linux, allow \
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
