//! tidydrive serve | set-password | doctor | safebin | clean-up | add-family | this-is-the-archive, each with --config FILE.

use anyhow::{Context, Result, bail};
use std::io::IsTerminal;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use tidydrive::config::Config;
use tidydrive::gate::Gate;
use tidydrive::worker::Worker;
use tidydrive::{auth, db, doctor, marks, safe, scan, web};

const USAGE: &str = "Usage: tidydrive serve|set-password|doctor [--config FILE]
       tidydrive safebin|clean-up|add-family|add-viewer ... [--config FILE]   (tidydrive safebin help)
       tidydrive this-is-the-archive [yes] [--config FILE]   (after you put another disk in place)
The config file is /etc/tidydrive/config.toml unless you name another.";

fn main() -> ExitCode {
    // Everything we make is for this user only.
    rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o077));
    match start() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("tidydrive: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn start() -> Result<ExitCode> {
    let mut args = std::env::args().skip(1);
    let Some(command) = args.next() else {
        bail!("{USAGE}")
    };
    let mut config_path = PathBuf::from("/etc/tidydrive/config.toml");
    let mut rest = Vec::new();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--config" => config_path = args.next().context(USAGE)?.into(),
            _ => rest.push(arg),
        }
    }
    let takes_more = matches!(
        command.as_str(),
        "safebin" | "clean-up" | "add-family" | "add-viewer" | "this-is-the-archive"
    );
    if !matches!(command.as_str(), "serve" | "set-password" | "doctor") && !takes_more {
        bail!("{USAGE}");
    }
    if !takes_more && !rest.is_empty() {
        bail!("{USAGE}");
    }
    let config = Config::load(&config_path)?;
    match command.as_str() {
        "doctor" => {
            let bad = doctor::run(&config, &config_path)?;
            Ok(if bad == 0 {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            })
        }
        "set-password" => {
            set_password(&config)?;
            Ok(ExitCode::SUCCESS)
        }
        "safebin" => safe::console::safebin(&config, &rest),
        "clean-up" => safe::console::clean_up(&config, &rest),
        "add-family" => safe::console::add_family(&config, &rest),
        "this-is-the-archive" => tidydrive::mounted::this_is_the_archive(&config, &rest),
        "add-viewer" => safe::console::add_viewer(&config, &rest),
        _ => {
            tracing_subscriber::fmt()
                .json()
                .with_env_filter(
                    tracing_subscriber::EnvFilter::try_from_env("TIDYDRIVE_LOG")
                        .unwrap_or_else(|_| "info".into()),
                )
                .with_writer(std::io::stderr)
                .init();
            serve(config)?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn set_password(config: &Config) -> Result<()> {
    config.prepare_data_dir()?;
    let conn = db::create(&config.db_path())?;
    let one = if std::io::stdin().is_terminal() {
        let one = rpassword::prompt_password("New password (not shown): ")?;
        let two = rpassword::prompt_password("Once more: ")?;
        if one != two {
            bail!("the two passwords are not the same");
        }
        one
    } else {
        // From a pipe, so that a script never has it on a command line.
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        line.trim_end_matches(['\r', '\n']).to_string()
    };
    auth::set_password(&conn, &one)?;
    println!("The password is set.");
    Ok(())
}

fn serve(config: Config) -> Result<()> {
    config.check_clock_zone()?;
    config.prepare_data_dir()?;
    let mut conn = db::create(&config.db_path())?;
    if !auth::has_password(&conn)? {
        bail!("no password is set yet; run: tidydrive set-password");
    }
    let root_id = scan::root_id(&conn, &config)?;
    if let Err(e) = safe::reindex::settle_doubts(&conn, &config, true) {
        tracing::warn!("hidden places written for a rename that was not done: {e:#}");
    }
    let (hidden, problem) = db::hidden_or_kept(&conn, &config.root.hidden_prefixes)?;
    if let Some(words) = problem {
        tracing::error!(problem = words, "hidden folders at start");
        eprintln!("{words}");
    }
    scan::groups::refresh_hidden(&mut conn, root_id, &hidden)?;
    marks::start(&mut conn, &config, root_id)?;
    let gate = Arc::new(Gate::new(config.schedule()?));
    gate.set_user_paused(db::setting(&conn, "paused")?.as_deref() == Some("1"));
    tidydrive::quiet::follow(&conn, &config, &gate)?;
    drop(conn);
    // Finish what a stop left half done in the Safe Bin before anything else.
    let engine = Arc::new(safe::Engine::new(&config, safe::clock::from_env()));
    // Not in the empty folder of an Archive that is not mounted: the worker does it when it is.
    if engine.begins()? {
        match engine.recover() {
            Ok(lines) => {
                for line in lines {
                    tracing::warn!(note = %line, "safe bin at start");
                }
            }
            // The program starts all the same: each action on the Safe Bin first finishes its batch.
            Err(e) => {
                tracing::error!(problem = %format!("{e:#}"), "the Safe Bin could not be looked at at the start")
            }
        }
    } else {
        eprintln!("{}", tidydrive::mounted::NOT_MOUNTED_SCAN);
    }
    safe::start_daily(engine.clone());
    let config = Arc::new(config);

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let mut listeners = Vec::new();
        for addr in &config.bind {
            let listener = tokio::net::TcpListener::bind(addr)
                .await
                .with_context(|| format!("cannot listen on {addr}"))?;
            listeners.push(listener);
        }
        let (worker, thread) = Worker::start(config.clone(), gate.clone(), engine.clone())?;
        let app = Arc::new(web::App {
            config: config.clone(),
            gate: gate.clone(),
            worker,
            guard: auth::Guard::new(&config.login),
            root_id,
            password_turn: tokio::sync::Semaphore::new(1),
            engine,
            streams: Default::default(),
            zips: Default::default(),
        });
        let router = web::router(app);
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let mut servers = Vec::new();
        for listener in listeners {
            tracing::info!(address = %listener.local_addr()?, "listening");
            let mut stopped = stopped.clone();
            let service = router
                .clone()
                .into_make_service_with_connect_info::<SocketAddr>();
            servers.push(tokio::spawn(async move {
                axum::serve(listener, service)
                    .with_graceful_shutdown(async move {
                        let _ = stopped.wait_for(|s| *s).await;
                    })
                    .await
            }));
        }
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = terminate.recv() => {}
        }
        tracing::info!("stopping");
        gate.stop();
        // Nobody waits for a read on a Windows share any more (ruling BT.2.9).
        tidydrive::shares::io::program_stops();
        let _ = stop.send(true);
        // Open connections get a moment; the worker stops within a chunk.
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            for server in servers {
                let _ = server.await;
            }
        })
        .await;
        let _ = tokio::task::spawn_blocking(move || thread.join()).await;
        safe::unsaved::write_waiting(|| db::open(&config.db_path()));
        if let Err(e) =
            db::open(&config.db_path()).and_then(|conn| scan::owed::at_stop(&conn, &config))
        {
            tracing::warn!(problem = %e, "the clean stop could not be written down");
        }
        Ok(())
    })
}
