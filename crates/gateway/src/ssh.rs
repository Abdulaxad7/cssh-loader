//! SSH connection setup: host key verification and authentication.

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use cssh_protocol::{Auth, Failure, Login, Trusted, host_label};
use russh::{
    ChannelMsg,
    client::{self, AuthResult, Handle, KeyboardInteractiveAuthResponse},
    keys::{
        HashAlg, PrivateKeyWithHashAlg, PublicKeyOrCertificate,
        agent::{AgentIdentity, client::AgentClient},
        known_hosts, load_secret_key,
    },
};
use russh_sftp::client::SftpSession;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const EXEC_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_OUTPUT: usize = 8 * 1024 * 1024;

pub fn fail(e: impl std::fmt::Display) -> Failure {
    Failure::Message(e.to_string())
}

pub struct Target {
    /// Jump hosts in order, then the server itself.
    pub route: Vec<Login>,
    pub trust: Vec<Trusted>,
    pub known_hosts: PathBuf,
}

pub fn default_known_hosts() -> PathBuf {
    std::env::home_dir()
        .unwrap_or_default()
        .join(".ssh/known_hosts")
}

pub struct Verifier {
    host: String,
    port: u16,
    trust: Vec<Trusted>,
    known_hosts: PathBuf,
    refusal: Arc<Mutex<Option<Failure>>>,
}

impl Verifier {
    fn verify(&self, key: &russh::keys::PublicKey) -> Result<(), Failure> {
        let presented = Trusted {
            host: host_label(&self.host, self.port),
            fingerprint: key.fingerprint(HashAlg::Sha256).to_string(),
        };
        let recorded = known_hosts::known_host_keys_path(&self.host, self.port, &self.known_hosts)
            .map_err(|e| fail(format!("Could not read known_hosts: {e}")))?;
        if recorded.iter().any(|(_, k)| k.key_data() == key.key_data()) {
            return Ok(());
        }
        // Any other recorded key means this is not the machine we know, even
        // when the algorithm differs from the recorded one.
        if !recorded.is_empty() {
            return Err(Failure::HostKeyChanged(presented));
        }
        // Approval is per host: it never carries over to another one.
        if !self.trust.contains(&presented) {
            return Err(Failure::UnknownHost(presented));
        }
        known_hosts::learn_known_hosts_path(&self.host, self.port, key, &self.known_hosts)
            .map_err(|e| fail(format!("Could not update known_hosts: {e}")))
    }
}

impl client::Handler for Verifier {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        match self.verify(&key.public_key()) {
            Ok(()) => Ok(true),
            Err(refusal) => {
                *self.refusal.lock().unwrap() = Some(refusal);
                Ok(false)
            }
        }
    }
}

pub struct Conn {
    pub handle: Handle<Verifier>,
    pub sftp: SftpSession,
    pub home: String,
    /// The tunnel runs through these, so they must live as long as it does.
    _jumps: Vec<Handle<Verifier>>,
}

pub struct Output {
    pub code: u32,
    pub stdout: String,
    pub stderr: String,
}

impl Conn {
    pub async fn open(target: Target) -> Result<Self, Failure> {
        let Target {
            route,
            trust,
            known_hosts,
        } = target;
        let mut hops: Vec<Handle<Verifier>> = Vec::new();
        let direct = route.len() == 1;
        for login in route {
            let label = host_label(&login.host, login.port);
            let step = sign_in(hops.last(), login, trust.clone(), known_hosts.clone());
            let result = tokio::time::timeout(CONNECT_TIMEOUT, step)
                .await
                .unwrap_or_else(|_| Err(fail("Timed out while connecting")));
            hops.push(result.map_err(|e| match e {
                Failure::Message(text) if !direct => fail(format!("{label}: {text}")),
                other => other,
            })?);
        }
        let handle = hops.pop().ok_or_else(|| fail("No server given"))?;
        tokio::time::timeout(CONNECT_TIMEOUT, Self::start(handle, hops))
            .await
            .map_err(|_| fail("Timed out while starting SFTP"))?
    }

    async fn start(
        handle: Handle<Verifier>,
        jumps: Vec<Handle<Verifier>>,
    ) -> Result<Self, Failure> {
        let channel = handle.channel_open_session().await.map_err(fail)?;
        channel
            .request_subsystem(true, "sftp")
            .await
            .map_err(fail)?;
        let sftp = SftpSession::new(channel.into_stream())
            .await
            .map_err(|e| fail(format!("The server refused SFTP: {e}")))?;
        let home = sftp.canonicalize(".").await.map_err(fail)?.to_string();
        Ok(Self {
            handle,
            sftp,
            home,
            _jumps: jumps,
        })
    }

    /// Runs a POSIX shell script. Callers must pass every value through [`quote`].
    pub async fn exec(&self, script: &str) -> Result<Output, Failure> {
        self.exec_within(EXEC_TIMEOUT, script).await
    }

    pub async fn exec_within(&self, limit: Duration, script: &str) -> Result<Output, Failure> {
        tokio::time::timeout(limit, self.exec_inner(script))
            .await
            .map_err(|_| fail("The server took too long to answer"))?
    }

    async fn exec_inner(&self, script: &str) -> Result<Output, Failure> {
        let mut channel = self.handle.channel_open_session().await.map_err(fail)?;
        // The login shell may not be POSIX (fish, csh), so always go through sh.
        channel
            .exec(true, format!("sh -c {}", quote(script)))
            .await
            .map_err(fail)?;
        let (mut out, mut err, mut code) = (Vec::new(), Vec::new(), None);
        while let Some(msg) = channel.wait().await {
            match msg {
                ChannelMsg::Data { data } => out.extend_from_slice(&data),
                ChannelMsg::ExtendedData { data, .. } => err.extend_from_slice(&data),
                ChannelMsg::ExitStatus { exit_status } => code = Some(exit_status),
                ChannelMsg::Failure => return Err(fail("The server refused to run a command")),
                _ => {}
            }
            if out.len() + err.len() > MAX_OUTPUT {
                return Err(fail("The server sent too much output"));
            }
        }
        Ok(Output {
            code: code.ok_or_else(|| fail("The command ended without an exit status"))?,
            stdout: String::from_utf8_lossy(&out).into_owned(),
            stderr: String::from_utf8_lossy(&err).into_owned(),
        })
    }
}

/// Connects and authenticates, tunnelling through `via` when given.
async fn sign_in(
    via: Option<&Handle<Verifier>>,
    login: Login,
    trust: Vec<Trusted>,
    known_hosts: PathBuf,
) -> Result<Handle<Verifier>, Failure> {
    let Login {
        host,
        port,
        user,
        auth,
    } = login;
    let mut config = client::Config::default();
    config.keepalive_interval = Some(Duration::from_secs(20));
    config.inactivity_timeout = None;
    // Ask for the key type we already have on record, as OpenSSH does.
    let recorded = known_hosts::known_host_keys_path(&host, port, &known_hosts).unwrap_or_default();
    let is_recorded = |a: &russh::keys::Algorithm| {
        recorded.iter().any(|(_, k)| {
            let r = k.algorithm();
            r == *a || (r.is_rsa() && a.clone().is_rsa())
        })
    };
    let mut algorithms = config.preferred.key.to_vec();
    algorithms.sort_by_key(|a| !is_recorded(a));
    config.preferred.key = algorithms.into();
    let config = Arc::new(config);

    let refusal = Arc::new(Mutex::new(None));
    let verifier = Verifier {
        host: host.clone(),
        port,
        trust,
        known_hosts,
        refusal: refusal.clone(),
    };
    let connected = match via {
        None => client::connect(config, (host.as_str(), port), verifier).await,
        Some(via) => {
            let tunnel = via
                .channel_open_direct_tcpip(host.as_str(), port.into(), "127.0.0.1", 0)
                .await
                .map_err(|e| fail(format!("The jump host could not reach it: {e}")))?;
            client::connect_stream(config, tunnel.into_stream(), verifier).await
        }
    };
    let mut handle = connected.map_err(|e| {
        let refusal = refusal.lock().unwrap().take();
        refusal.unwrap_or_else(|| match e {
            // OpenSSH drops clients like this for a while after repeated failures.
            russh::Error::Disconnect | russh::Error::HUP => fail(
                "The server closed the connection before sign-in. After several failed attempts \
                 servers often block an address for a short time, so wait a minute and try again",
            ),
            e => fail(format!("Could not connect: {e}")),
        })
    })?;
    authenticate(&mut handle, &user, auth).await?;
    Ok(handle)
}

/// Quotes a value as a single POSIX shell word.
pub fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

async fn authenticate(
    handle: &mut Handle<Verifier>,
    user: &str,
    auth: Auth,
) -> Result<(), Failure> {
    let ok = match auth {
        Auth::Password(password) => {
            handle
                .authenticate_password(user, password.clone())
                .await
                .map_err(fail)?
                .success()
                || keyboard_interactive(handle, user, password).await?
        }
        Auth::Key { path, passphrase } => {
            let path = match path.strip_prefix("~/") {
                Some(rest) => std::env::home_dir().unwrap_or_default().join(rest),
                None => PathBuf::from(path),
            };
            let key = load_secret_key(path, passphrase.as_deref())
                .map_err(|e| fail(format!("Could not load the private key: {e}")))?;
            let hash = handle
                .best_supported_rsa_hash()
                .await
                .map_err(fail)?
                .flatten();
            handle
                .authenticate_publickey(user, PrivateKeyWithHashAlg::new(Arc::new(key), hash))
                .await
                .map_err(fail)?
                .success()
        }
        Auth::Agent => agent(handle, user).await?,
    };
    ok.then_some(())
        .ok_or_else(|| fail("The server rejected these credentials"))
}

/// Many servers offer passwords only through a keyboard-interactive prompt.
async fn keyboard_interactive(
    handle: &mut Handle<Verifier>,
    user: &str,
    password: String,
) -> Result<bool, Failure> {
    let mut password = Some(password);
    let mut step = handle
        .authenticate_keyboard_interactive_start(user, None)
        .await
        .map_err(fail)?;
    loop {
        let prompts = match step {
            KeyboardInteractiveAuthResponse::Success => return Ok(true),
            KeyboardInteractiveAuthResponse::Failure { .. } => return Ok(false),
            KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. } => prompts,
        };
        let answers = match prompts.len() {
            0 => vec![],
            1 if !prompts[0].echo && password.is_some() => vec![password.take().unwrap()],
            _ => {
                return Err(fail(
                    "The server asks for a second factor, which is not supported yet",
                ));
            }
        };
        step = handle
            .authenticate_keyboard_interactive_respond(answers)
            .await
            .map_err(fail)?;
    }
}

async fn agent(handle: &mut Handle<Verifier>, user: &str) -> Result<bool, Failure> {
    let mut agent = AgentClient::connect_env()
        .await
        .map_err(|e| fail(format!("Could not reach ssh-agent: {e}")))?;
    let identities = agent.request_identities().await.map_err(fail)?;
    if identities.is_empty() {
        return Err(fail("ssh-agent holds no keys. Add one with ssh-add"));
    }
    let hash = handle
        .best_supported_rsa_hash()
        .await
        .map_err(fail)?
        .flatten();
    for identity in identities {
        let result: AuthResult = match identity {
            AgentIdentity::PublicKey { key, .. } => handle
                .authenticate_publickey_with(user, key, hash, &mut agent)
                .await
                .map_err(fail)?,
            AgentIdentity::Certificate { certificate, .. } => handle
                .authenticate_certificate_with(user, certificate, hash, &mut agent)
                .await
                .map_err(fail)?,
        };
        if result.success() {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::quote;

    #[test]
    fn quoting_neutralises_shell_syntax() {
        for nasty in [
            "a b",
            "it's",
            "$(id)",
            "`id`",
            "; rm -rf /",
            "a\nb",
            "",
            "\\'",
        ] {
            let out = std::process::Command::new("sh")
                .args(["-c", &format!("printf %s {}", quote(nasty))])
                .output()
                .unwrap();
            assert_eq!(String::from_utf8(out.stdout).unwrap(), nasty);
        }
    }
}
