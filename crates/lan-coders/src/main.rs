use std::net::SocketAddr;
use std::path::Path;
use std::process::ExitCode;

use lan_coders::cli::{self, Command};
use lan_coders::db::Db;
use lan_coders::power::WolSender;
use lan_coders::probe::{self, StatusBoard};
use lan_coders::web;
use tokio::net::TcpListener;
use tracing::Level;

fn main() -> ExitCode {
    let command = match cli::parse(std::env::args().skip(1), |name| std::env::var(name).ok()) {
        Ok(command) => command,
        Err(error) => {
            eprintln!("lan-coders: {error}\n\n{}", cli::USAGE);
            return ExitCode::from(2);
        }
    };
    match command {
        Command::Help => println!("{}", cli::USAGE),
        Command::Version => println!("lan-coders {}", lan_coders::VERSION),
        Command::Serve { listen, data_dir } => {
            init_logging();
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("tokio runtime");
            if let Err(error) = runtime.block_on(serve(listen, &data_dir)) {
                tracing::error!(%error, "server stopped");
                return ExitCode::FAILURE;
            }
        }
    }
    ExitCode::SUCCESS
}

async fn serve(listen: SocketAddr, data_dir: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let db = Db::open(data_dir)?;
    tracing::info!(path = %data_dir.display(), "database open");
    let state = web::AppState {
        db: db.clone(),
        status: StatusBoard::default(),
        wol: WolSender::Udp,
    };
    tokio::spawn(probe::run(db, state.status.clone()));

    let assets = web::Assets::embedded();
    let listener = TcpListener::bind(listen).await?;
    tracing::info!(
        address = %listener.local_addr()?,
        assets = assets.len(),
        version = lan_coders::VERSION,
        "listening"
    );
    let router = web::router(assets, state, web::AccessPolicy::loopback());
    web::serve(listener, router, shutdown_signal()).await?;
    tracing::info!("stopped");
    Ok(())
}

fn init_logging() {
    let level = match std::env::var("LAN_CODERS_LOG").as_deref() {
        Ok("error") => Level::ERROR,
        Ok("warn") => Level::WARN,
        Ok("debug") => Level::DEBUG,
        Ok("trace") => Level::TRACE,
        _ => Level::INFO,
    };
    tracing_subscriber::fmt().with_max_level(level).init();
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
