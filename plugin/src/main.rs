//! updates: the system's pending updates, the distribution's news and a reboot a new kernel wants, as a
//! Yoke Plugin unit.
//!
//!   updates [--state <dir>] [--every <hours>]
//!
//! `--state` is where the copy of the sync databases and what was told of the news are kept; `--every`
//! how many hours pass between two looks (3 by default).

use std::sync::Arc;
use std::time::Duration;

use updates::arch::{Arch, System};
use updates::plugin::{declaration, handle, Updates};
use yoke_sdk::plugin::{start, Event};

/// The first look waits this long after the start, for the network to come up with the session.
const FIRST: Duration = Duration::from_secs(90);
/// How often the installed packages' time is looked at, to compare again after pacman ran.
const INSTALLED: Duration = Duration::from_secs(30);

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--manifest") {
        print!("{}", declaration().manifest());
        return;
    }
    let (mut state, mut every) = (None, 3.0_f64);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--state" => state = it.next().map(std::path::PathBuf::from),
            "--every" => every = it.next().and_then(|h| h.parse().ok()).filter(|h: &f64| *h >= 0.25).unwrap_or(every),
            other => eprintln!("updates: {other} is not an argument it takes"),
        }
    }
    let unit = match start(&declaration()).await {
        Ok(unit) => Arc::new(unit),
        Err(err) => {
            eprintln!("updates: {err}");
            std::process::exit(1);
        }
    };
    let db = state.clone().unwrap_or_else(std::env::temp_dir).join("db");
    let system = Arc::new(Arch { db });
    let p = Updates::new(system.clone(), state);
    let helper = system.helper().map(|h| format!(", the AUR through {h}")).unwrap_or_default();
    let _ = unit.health(0, &format!("looking at pacman's repositories{helper} every {every} h")).await;

    let first = tokio::time::sleep(FIRST);
    tokio::pin!(first);
    let mut first_done = false;
    let mut clock = tokio::time::interval_at(tokio::time::Instant::now() + FIRST + Duration::from_secs_f64(every * 3600.0), Duration::from_secs_f64(every * 3600.0));
    let mut installed = tokio::time::interval(INSTALLED);
    let mut seen = system.installed_at();
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("updates listens for SIGTERM");
    loop {
        tokio::select! {
            event = unit.next() => match event {
                None | Some(Event::Ended(_)) => return,
                Some(Event::Activated(a)) => {
                    if let Err(err) = p.activated(unit.as_ref(), &a.stream).await {
                        eprintln!("updates: {err}");
                    }
                }
                Some(Event::Stopped { stream }) => p.stopped(&stream),
                Some(event) => {
                    let (unit, p) = (unit.clone(), p.clone());
                    tokio::spawn(async move {
                        if let Err(err) = handle(unit.as_ref(), &event, &p).await {
                            eprintln!("updates: {err}");
                        }
                    });
                }
            },
            _ = &mut first, if !first_done => {
                first_done = true;
                let (unit, p) = (unit.clone(), p.clone());
                tokio::spawn(async move { let _ = p.look(unit.as_ref(), true).await; });
            }
            _ = clock.tick() => {
                let (unit, p) = (unit.clone(), p.clone());
                tokio::spawn(async move { let _ = p.look(unit.as_ref(), true).await; });
            }
            _ = installed.tick() => {
                let now = system.installed_at();
                if now != seen && !system.busy() {
                    seen = now;
                    if first_done {
                        let (unit, p) = (unit.clone(), p.clone());
                        tokio::spawn(async move { let _ = p.look(unit.as_ref(), false).await; });
                    }
                }
            }
            _ = term.recv() => {
                let _ = unit.close().await;
                while let Some(event) = unit.next().await {
                    if matches!(event, Event::Ended(_)) {
                        break;
                    }
                }
                return;
            }
        }
    }
}
