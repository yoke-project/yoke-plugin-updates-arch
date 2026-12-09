//! The updates Plugin: what waits to be installed, the distribution's news and a reboot a new kernel
//! wants, as a question, a stream, a command and occurrences.
//!
//! - **`updates.status` is a question and a stream of the same record**, with a sequence: the packages a
//!   newer version waits for, in the repositories and in the AUR, the latest news, the kernel running and
//!   whether a reboot is wanted, when the system was last upgraded, and when it was last looked at. A
//!   client that subscribes and then asks holds the present, and drops what the stream brings at or below
//!   the sequence it was answered with.
//! - **`updates.check`** looks now, rather than at the next turn of the clock.
//! - **Occurrences** say what a person wants to know: `updates.available` when a newer version waits that
//!   did not before, `updates.news` for news not told before, `updates.reboot` when the running kernel was
//!   replaced. What was told of the news is kept in the unit's storage.
//! - **The system is looked at every few hours** (`--every`), the first time a moment after the start;
//!   what is installed is compared again, without the network, whenever pacman changes it.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};
use yoke_sdk::plugin::{Capability, Command, Declaration, Event, Object, Outcome, Question, Severity, Stream, Unit};

use crate::arch::{Kernel, News, Package, System};

pub const PLUGIN: &str = "com.yoke.updates.arch";
pub const SCHEMA: u32 = 1;

pub const STATUS: &str = "updates.status";
pub const QUERIES: [&str; 1] = [STATUS];
pub const CHECK: &str = "updates.check";
pub const COMMANDS: [&str; 1] = [CHECK];
pub const STREAMS: [&str; 1] = [STATUS];
pub const AVAILABLE: &str = "updates.available";
pub const NEWS: &str = "updates.news";
pub const REBOOT: &str = "updates.reboot";
pub const OCCURRENCES: [&str; 3] = [AVAILABLE, NEWS, REBOOT];
/// The news the status carries.
pub const NEWS_KEPT: usize = 8;

pub fn declaration() -> Declaration {
    let answer = |q: &&str| Capability { name: format!("query.{q}.answer"), governs: Object::Query(q.to_string()) };
    let accept = |c: &&str| Capability { name: format!("command.{c}.accept"), governs: Object::Command(c.to_string()) };
    let publish = |s: &&str| Capability { name: format!("stream.{s}.publish"), governs: Object::Stream(s.to_string()) };
    let report = |o: &&str| Capability { name: format!("event.{o}.report"), governs: Object::Occurrence(o.to_string()) };
    Declaration {
        id: PLUGIN.into(),
        // The copy of the sync databases, and what was told of the news.
        needs: vec!["storage:state".into()],
        queries: QUERIES.iter().map(|q| q.to_string()).collect(),
        commands: COMMANDS.iter().map(|c| c.to_string()).collect(),
        streams: vec![Stream { id: STATUS.into(), tolerates_loss: false, tolerates_reorder: false, max_frame: 0 }],
        occurrences: OCCURRENCES.iter().map(|o| o.to_string()).collect(),
        capabilities: QUERIES
            .iter()
            .map(answer)
            .chain(COMMANDS.iter().map(accept))
            .chain(STREAMS.iter().map(publish))
            .chain(OCCURRENCES.iter().map(report))
            .collect(),
        ..Default::default()
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NoInput {}

fn input<T: DeserializeOwned>(what: &str, payload: &[u8]) -> Result<T, String> {
    let payload = if payload.iter().all(u8::is_ascii_whitespace) { b"{}".as_slice() } else { payload };
    serde_json::from_slice(payload).map_err(|e| format!("the payload is not what {what} takes: {e}"))
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

pub trait Acts {
    fn answer(&self, q: &Question, payload: Vec<u8>) -> impl std::future::Future<Output = Result<(), yoke_sdk::base::Error>>;
    fn fail(&self, q: &Question, code: &str, message: &str) -> impl std::future::Future<Output = Result<(), yoke_sdk::base::Error>>;
    fn ack(&self, c: &Command, outcome: Outcome, line: &str) -> impl std::future::Future<Output = Result<(), yoke_sdk::base::Error>>;
    fn emit(&self, stream: &str, payload: Vec<u8>) -> impl std::future::Future<Output = Result<(), yoke_sdk::base::Error>>;
    fn report(&self, occurrence: &str, severity: u8, line: &str, detail: Value) -> impl std::future::Future<Output = Result<(), yoke_sdk::base::Error>>;
}

impl Acts for Unit {
    async fn answer(&self, q: &Question, payload: Vec<u8>) -> Result<(), yoke_sdk::base::Error> {
        Unit::answer(self, q, payload).await
    }
    async fn fail(&self, q: &Question, code: &str, message: &str) -> Result<(), yoke_sdk::base::Error> {
        Unit::fail(self, &q.id, code, message).await
    }
    async fn ack(&self, c: &Command, outcome: Outcome, line: &str) -> Result<(), yoke_sdk::base::Error> {
        Unit::ack(self, c, outcome, line).await
    }
    async fn emit(&self, stream: &str, payload: Vec<u8>) -> Result<(), yoke_sdk::base::Error> {
        Unit::emit(self, stream, payload).await
    }
    async fn report(&self, occurrence: &str, severity: u8, line: &str, detail: Value) -> Result<(), yoke_sdk::base::Error> {
        Unit::report(self, occurrence, Some(Severity::of(severity)), line, detail.to_string().into_bytes()).await
    }
}

#[derive(Default)]
struct State {
    sequence: u64,
    at: u64,
    repo: Vec<Package>,
    aur: Option<Vec<Package>>,
    news: Vec<News>,
    kernel: Kernel,
    last_upgrade: Option<u64>,
    checking: bool,
    checked_at: Option<u64>,
    errors: Vec<String>,
    /// The versions waiting at the last look: what is new since is told.
    known: Option<BTreeSet<(String, String)>>,
    /// The newest news told, in ms; None before the first reading.
    news_told: Option<u64>,
}

pub struct Updates {
    system: Arc<dyn System>,
    store: Option<PathBuf>,
    state: Mutex<State>,
    flows: AtomicBool,
    /// One look at a time.
    looking: tokio::sync::Mutex<()>,
}

impl Updates {
    pub fn new(system: Arc<dyn System>, store: Option<PathBuf>) -> Arc<Updates> {
        let news_told = store.as_ref().and_then(|p| std::fs::read_to_string(p.join("news-told")).ok()).and_then(|t| t.trim().parse().ok());
        let state = State { news_told, kernel: system.kernel(), last_upgrade: system.last_upgrade(), ..Default::default() };
        Arc::new(Updates { system, store, state: Mutex::new(state), flows: AtomicBool::new(false), looking: tokio::sync::Mutex::new(()) })
    }

    fn record(&self, s: &State) -> Value {
        let aur_count = s.aur.as_ref().map_or(0, Vec::len);
        json!({
            "schema": SCHEMA, "sequence": s.sequence, "at": s.at,
            "count": s.repo.len() + aur_count,
            "packages": s.repo,
            "aur": s.aur,
            "helper": self.system.helper(),
            "news": s.news,
            "kernel": s.kernel.running,
            "reboot": s.kernel.reboot,
            "last_upgrade": s.last_upgrade,
            "checking": s.checking,
            "checked_at": s.checked_at,
            "errors": s.errors,
        })
    }

    async fn publish(&self, u: &impl Acts) -> Result<(), yoke_sdk::base::Error> {
        let record = {
            let mut s = self.state.lock().unwrap();
            s.sequence += 1;
            s.at = now_ms();
            self.record(&s)
        };
        if self.flows.load(Ordering::Relaxed) {
            u.emit(STATUS, record.to_string().into_bytes()).await
        } else {
            Ok(())
        }
    }

    /// Looks at the system: with `network`, the databases are synced and the AUR and the news asked;
    /// without, what is installed is compared with what the databases last said. Says what is new.
    pub async fn look(&self, u: &impl Acts, network: bool) -> Result<(), yoke_sdk::base::Error> {
        let _one = self.looking.lock().await;
        if self.system.busy() {
            return Ok(());
        }
        self.state.lock().unwrap().checking = true;
        let _ = self.publish(u).await;
        let repo = self.system.repo(network).await;
        let aur = self.system.aur().await;
        let news = if network { Some(self.system.news().await) } else { None };
        let kernel = self.system.kernel();
        let last_upgrade = self.system.last_upgrade();

        let mut told: Vec<(&'static str, u8, String, Value)> = vec![];
        {
            let mut s = self.state.lock().unwrap();
            s.checking = false;
            s.errors.clear();
            match repo {
                Ok(p) => s.repo = p,
                Err(e) => s.errors.push(e),
            }
            match aur {
                Some(Ok(p)) => s.aur = Some(p),
                Some(Err(e)) => s.errors.push(e),
                None => s.aur = None,
            }
            if let Some(news) = news {
                match news {
                    Ok(mut n) => {
                        n.truncate(NEWS_KEPT);
                        let newest = n.iter().map(|x| x.at).max().unwrap_or(0);
                        match s.news_told {
                            // The first reading tells nothing: what was published before is not news.
                            None => s.news_told = Some(newest),
                            Some(before) => {
                                for item in n.iter().filter(|x| x.at > before) {
                                    told.push((NEWS, 30, format!("Arch Linux news: {}", item.title), json!({ "schema": SCHEMA, "title": item.title, "link": item.link, "at": item.at })));
                                }
                                s.news_told = Some(before.max(newest));
                            }
                        }
                        s.news = n;
                    }
                    Err(e) => s.errors.push(e),
                }
            }
            if network {
                s.checked_at = Some(now_ms());
            }
            let now: BTreeSet<(String, String)> = s.repo.iter().chain(s.aur.iter().flatten()).map(|p| (p.name.clone(), p.to.clone())).collect();
            let fresh = match &s.known {
                Some(before) => now.difference(before).count(),
                None => now.len(),
            };
            if fresh > 0 {
                let line = match now.len() {
                    1 => "1 update is available".to_string(),
                    n => format!("{n} updates are available"),
                };
                told.push((AVAILABLE, 10, line, json!({ "schema": SCHEMA, "count": now.len(), "new": fresh })));
            }
            s.known = Some(now);
            if kernel.reboot && !s.kernel.reboot {
                told.push((REBOOT, 30, format!("a new kernel was installed: restart to leave {}", kernel.running), json!({ "schema": SCHEMA, "running": kernel.running })));
            }
            s.kernel = kernel;
            s.last_upgrade = last_upgrade;
        }
        if let (Some(dir), Some(at)) = (&self.store, self.state.lock().unwrap().news_told) {
            let _ = std::fs::create_dir_all(dir);
            let _ = std::fs::write(dir.join("news-told"), at.to_string());
        }
        let mut first = self.publish(u).await;
        for (o, sev, line, detail) in told {
            first = first.and(u.report(o, sev, &line, detail).await);
        }
        first
    }

    pub async fn activated(&self, u: &impl Acts, stream: &str) -> Result<(), yoke_sdk::base::Error> {
        if stream != STATUS {
            return Ok(());
        }
        self.flows.store(true, Ordering::Relaxed);
        let record = self.record(&self.state.lock().unwrap());
        u.emit(STATUS, record.to_string().into_bytes()).await
    }

    pub fn stopped(&self, stream: &str) {
        if stream == STATUS {
            self.flows.store(false, Ordering::Relaxed);
        }
    }

    pub fn status(&self) -> Value {
        self.record(&self.state.lock().unwrap())
    }
}

pub async fn handle(u: &impl Acts, event: &Event, p: &Updates) -> Result<(), yoke_sdk::base::Error> {
    match event {
        Event::Question(q) if q.r#type == STATUS => match input::<NoInput>(STATUS, &q.payload) {
            Ok(_) => u.answer(q, p.status().to_string().into_bytes()).await,
            Err(e) => u.fail(q, "invalid", &e).await,
        },
        Event::Command(c) if c.r#type == CHECK => match input::<NoInput>(CHECK, &c.payload) {
            Ok(_) => {
                p.look(u, true).await?;
                let s = p.status();
                match s["errors"].as_array().and_then(|e| e.first()).and_then(Value::as_str) {
                    Some(e) => u.ack(c, Outcome::Failed, &format!("backend: {e}")).await,
                    None => u.ack(c, Outcome::Done, &format!("{} updates are available", s["count"])).await,
                }
            }
            Err(e) => u.ack(c, Outcome::Failed, &format!("invalid: {e}")).await,
        },
        _ => Ok(()),
    }
}
