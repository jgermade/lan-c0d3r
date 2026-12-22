mod release;

use std::io::{BufRead, Write};
use std::path::Path;
use std::process::ExitCode;

use lan_c0d3r::access::{Access, SshState};
use lan_c0d3r::auth::{Auth, Clock};
use lan_c0d3r::cli::{self, Command, LanOptions};
use lan_c0d3r::db::{self, Db};
use lan_c0d3r::lan::Lan;
use lan_c0d3r::power::WolSender;
use lan_c0d3r::probe::{self, StatusBoard};
use lan_c0d3r::service::{self, SYSTEM_DATA_DIR};
use lan_c0d3r::{keys, net, tls, web};
use tokio::net::TcpListener;
use tracing::Level;

type Error = Box<dyn std::error::Error>;

fn main() -> ExitCode {
    let system_data_dir = Path::new(SYSTEM_DATA_DIR);
    let command = match cli::parse(
        std::env::args().skip(1),
        |name| std::env::var(name).ok(),
        system_data_dir.is_dir().then_some(system_data_dir),
    ) {
        Ok(command) => command,
        Err(error) => {
            eprintln!("lan-c0d3r: {error}\n\n{}", cli::USAGE);
            return ExitCode::from(2);
        }
    };
    if let Command::Serve { data_dir, .. }
    | Command::SetupUrl { data_dir, .. }
    | Command::TotpReset { data_dir, .. }
    | Command::RemoveMachines { data_dir, .. } = &command
    {
        let typed = service::command_line(std::env::args().skip(1));
        if let Err(error) = service::check_owner(data_dir, &typed) {
            eprintln!("lan-c0d3r: {error}");
            return ExitCode::FAILURE;
        }
    }
    let runtime = || {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio runtime")
    };
    match command {
        Command::HostTerminalHelper => {
            let broker = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("local terminal runtime");
            if let Err(error) = broker.block_on(lan_c0d3r::host_terminal::serve()) {
                eprintln!("Host terminal helper: {error}");
                return ExitCode::FAILURE;
            }
        }
        Command::VerifyRelease(version) => {
            if let Err(error) = release::check(&version) {
                eprintln!("Release verification failed: {error}");
                return ExitCode::FAILURE;
            }
        }
        Command::Help => println!("{}", cli::USAGE),
        Command::Version => println!("lan-c0d3r {}", lan_c0d3r::VERSION),
        Command::Serve { lan, data_dir } => {
            init_logging();
            if let Err(error) = runtime().block_on(serve(lan, &data_dir)) {
                tracing::error!(%error, "server stopped");
                return ExitCode::FAILURE;
            }
        }
        Command::SetupUrl { lan, data_dir } => {
            if let Err(error) = runtime().block_on(setup_url(lan, &data_dir)) {
                eprintln!("lan-c0d3r: {error}");
                return ExitCode::FAILURE;
            }
        }
        Command::TotpReset { yes, data_dir } => {
            if let Err(error) = runtime().block_on(totp_reset(yes, &data_dir)) {
                eprintln!("lan-c0d3r: {error}");
                return ExitCode::FAILURE;
            }
        }
        Command::RemoveMachines { yes, data_dir } => {
            if let Err(error) = runtime().block_on(remove_machines(yes, &data_dir)) {
                eprintln!("lan-c0d3r: {error}");
                return ExitCode::FAILURE;
            }
        }
    }
    ExitCode::SUCCESS
}

async fn serve(options: LanOptions, data_dir: &Path) -> Result<(), Error> {
    let db = Db::open(data_dir)?;
    tracing::info!(path = %data_dir.display(), "database open");
    let lan = Lan::from_options(net::hostname(), options);
    let cert = tls::load_or_create(
        &db,
        data_dir,
        &lan.cert_names(),
        &net::local_addresses(),
        db::unix_now(),
        true,
    )
    .await?;
    lan.store(&db).await?;

    let auth = Auth::new(db.clone(), Clock::default(), &lan.hostname);
    if !auth.is_set_up().await? {
        // The link itself is a secret: it goes to the terminal, never the log.
        tracing::warn!("TOTP is not set up: run `lan-c0d3r setup-url` on the gateway for the link");
    }
    let state = web::AppState::new(db.clone(), StatusBoard::default(), WolSender::Udp, auth);
    tokio::spawn(probe::run(db, state.status.clone()));
    tokio::spawn(web::monitor());
    tokio::spawn(web::updates::monitor(state.clone()));

    let assets = web::Assets::embedded();
    state
        .tunnel
        .start(web::tunnel_router(assets, state.clone()))
        .await?;
    let listener = tls::TlsListener::new(
        TcpListener::bind(lan.listen).await?,
        tls::server_config(&cert)?,
    )?;
    tracing::info!(
        address = %lan.listen,
        names = ?lan.names(),
        fingerprint = cert.fingerprint,
        assets = assets.len(),
        version = lan_c0d3r::VERSION,
        "listening (HTTPS)"
    );
    let router = web::router(assets, state, web::AccessPolicy::lan(&lan.names()));
    // Listening, with the names stored for setup-url.
    service::notify_ready();
    web::serve(listener, router, shutdown_signal()).await?;
    tracing::info!("stopped");
    Ok(())
}

/// Opens the database and access control for a command run by hand.
async fn open(data_dir: &Path) -> Result<(Db, Auth, String), Error> {
    let db = Db::open(data_dir)?;
    let hostname = net::hostname();
    let auth = Auth::new(db.clone(), Clock::default(), &hostname);
    Ok((db, auth, hostname))
}

async fn setup_url(options: LanOptions, data_dir: &Path) -> Result<(), Error> {
    let (db, auth, hostname) = open(data_dir).await?;
    if auth.is_set_up().await? {
        return Err(
            "TOTP is set up already. To start over, without the old authenticator: \
                    lan-c0d3r totp reset"
                .into(),
        );
    }
    let lan = Lan::from_options_or_stored(&db, hostname, options).await?;
    print_setup(&db, &auth, &lan, data_dir).await
}

async fn print_setup(db: &Db, auth: &Auth, lan: &Lan, data_dir: &Path) -> Result<(), Error> {
    let addresses = net::local_addresses();
    let cert = tls::load_or_create(
        db,
        data_dir,
        &lan.cert_names(),
        &addresses,
        db::unix_now(),
        false,
    )
    .await?;
    let token = auth.new_setup_token().await?;
    let links = lan.setup_links(&token, &addresses);
    println!("Open this link on a device on the gateway's LAN, to set up the authenticator:\n");
    for link in links {
        println!("  {link}");
    }
    println!(
        "\nThe browser warns about the certificate: the gateway made it itself.\n\
         Go on only if its SHA-256 fingerprint is:\n\n  {}\n\n\
         The link works once. `lan-c0d3r setup-url` makes a new one, which replaces it.",
        cert.fingerprint
    );
    Ok(())
}

async fn totp_reset(yes: bool, data_dir: &Path) -> Result<(), Error> {
    let (db, auth, hostname) = open(data_dir).await?;
    let devices = auth.devices().await?.len();
    if !yes {
        print!(
            "This removes the authenticator secret and signs out every device ({devices}).\n\
             Type yes to go on: "
        );
        std::io::stdout().flush()?;
        let mut answer = String::new();
        std::io::stdin().lock().read_line(&mut answer)?;
        if answer.trim() != "yes" {
            return Err("nothing changed".into());
        }
    }
    let removed = auth.reset().await?;
    println!("TOTP reset: {removed} device(s) signed out.\n");
    let lan = Lan::from_options_or_stored(&db, hostname, LanOptions::default()).await?;
    print_setup(&db, &auth, &lan, data_dir).await
}

/// Asks before a command that cannot be undone: true when the answer is yes.
fn confirm(question: &str) -> Result<bool, Error> {
    print!("{question}\nType yes to go on: ");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().lock().read_line(&mut answer)?;
    Ok(answer.trim() == "yes")
}

/// For `setup.sh uninstall --purge`: each machine's line out of its
/// `authorized_keys`, then the machine. One it cannot reach stays, so it can
/// be tried again once awake; the command then fails, naming it.
async fn remove_machines(yes: bool, data_dir: &Path) -> Result<(), Error> {
    let db = Db::open(data_dir)?;
    let machines = db
        .list_machines()
        .await
        .map_err(|error| error.to_string())?;
    if machines.is_empty() {
        println!("No machines to remove.");
    } else if !yes
        && !confirm(&format!(
            "This removes lan-c0d3r' line from the authorized_keys of {} machine(s), over \
             SSH, and then the machines from lan-c0d3r.",
            machines.len()
        ))?
    {
        return Err("nothing changed".into());
    }
    let gateway_id = db.gateway_id().await?;
    let access = Access::new(db.clone());
    let mut stayed = Vec::new();
    for machine in &machines {
        let name = &machine.name;
        let mark = keys::line_comment(&gateway_id, machine.id);
        // Without a pinned host key lan-c0d3r never logged in there, and
        // cannot now.
        let pinned = access.summary(machine.id).await?.state != SshState::NeedsHostKey;
        match access.delete(machine, pinned).await {
            Ok(_) if pinned => println!("{name}: its line is removed, and the machine."),
            Ok(_) => println!(
                "{name}: removed. Its SSH set-up was not finished, so lan-c0d3r never logged \
                 in there: if its line was added, remove it by hand (the line that ends in \
                 {mark})."
            ),
            Err(error) => {
                println!("{name}: not reached ({error}). It stays.");
                stayed.push(format!("{name} ({mark})"));
            }
        }
    }
    if let Some(settings) = db.tunnel_settings().await? {
        let place = settings
            .dashboard
            .clone()
            .unwrap_or_else(|| settings.server());
        println!(
            "The tunnel's key is still on the tunnel server: remove it from the subdomain {} \
             there ({place}).",
            settings.subdomain
        );
    }
    if !stayed.is_empty() {
        return Err(format!(
            "{} machine(s) could not be reached and stay: {}. Run this again once they are \
             awake, or remove their lines by hand.",
            stayed.len(),
            stayed.join(", ")
        )
        .into());
    }
    Ok(())
}

fn init_logging() {
    use std::io::IsTerminal;

    let level = match std::env::var("LAN_C0D3R_LOG").as_deref() {
        Ok("error") => Level::ERROR,
        Ok("warn") => Level::WARN,
        Ok("debug") => Level::DEBUG,
        Ok("trace") => Level::TRACE,
        _ => Level::INFO,
    };
    // Colours only on a terminal: not in the journal, nor in a file.
    let colours = std::io::stdout().is_terminal()
        && std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty());
    let logger = tracing_subscriber::fmt()
        .with_max_level(level)
        .with_ansi(colours);
    // The journal stamps each line itself.
    if std::env::var_os("JOURNAL_STREAM").is_some() {
        logger.without_time().init();
    } else {
        logger.init();
    }
}

/// Ctrl-C, or SIGTERM (what systemd sends to stop the service).
async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut stream) => {
                stream.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
}
