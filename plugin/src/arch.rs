//! What Arch Linux says of itself: the packages a newer version waits for, in the repositories (as
//! `checkupdates` finds them, on a copy of the sync databases, so that the system's own are never synced
//! half-way) and in the AUR (through `yay` or `paru`); the distribution's news; the kernel running and the
//! one installed; and when the system was last upgraded.

use std::path::{Path, PathBuf};
use std::time::Duration;

use async_trait::async_trait;
use serde::Serialize;
use tokio::process::Command;

pub const PACMAN_DB: &str = "/var/lib/pacman";
pub const PACMAN_LOG: &str = "/var/log/pacman.log";
pub const NEWS: &str = "https://archlinux.org/feeds/news/";
/// The longest a sync of the databases, or a question to the AUR, may take.
pub const WAIT: Duration = Duration::from_secs(180);

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Package {
    pub name: String,
    pub from: String,
    pub to: String,
    /// `core`, `extra`, … or `aur`.
    pub repo: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct News {
    pub title: String,
    pub link: String,
    /// Milliseconds since the epoch.
    pub at: u64,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize)]
pub struct Kernel {
    pub running: String,
    /// The running kernel's modules are gone: a newer one was installed in its place.
    pub reboot: bool,
}

/// What the Plugin asks the system. Behind a trait, so that a test stands in for it.
#[async_trait]
pub trait System: Send + Sync {
    /// The packages of the repositories a newer version waits for; with `sync`, the databases' copy is
    /// synced first, else what it last held is compared with what is installed now.
    async fn repo(&self, sync: bool) -> Result<Vec<Package>, String>;
    /// The packages of the AUR a newer version waits for; None where no AUR helper is installed.
    async fn aur(&self) -> Option<Result<Vec<Package>, String>>;
    async fn news(&self) -> Result<Vec<News>, String>;
    fn kernel(&self) -> Kernel;
    /// When the system was last upgraded whole, in milliseconds since the epoch.
    fn last_upgrade(&self) -> Option<u64>;
    /// pacman runs: what it holds is not read meanwhile.
    fn busy(&self) -> bool;
    /// When the installed packages last changed, as the local database's time says.
    fn installed_at(&self) -> Option<std::time::SystemTime>;
    /// The AUR helper found, if any.
    fn helper(&self) -> Option<String>;
}

/// `name old -> new` lines, as `pacman -Qu` and `yay -Qua` print them.
pub fn pending(text: &str, repo_of: impl Fn(&str) -> String) -> Vec<Package> {
    text.lines()
        .filter_map(|l| {
            let mut w = l.split_whitespace();
            let (name, from, arrow, to) = (w.next()?, w.next()?, w.next()?, w.next()?);
            (arrow == "->").then(|| Package { name: name.into(), from: from.into(), to: to.into(), repo: repo_of(name) })
        })
        .collect()
}

fn between<'a>(text: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let start = text.find(open)? + open.len();
    let end = text[start..].find(close)? + start;
    Some(&text[start..end])
}

fn unescape(s: &str) -> String {
    let s = s.trim();
    let s = s.strip_prefix("<![CDATA[").and_then(|s| s.strip_suffix("]]>")).unwrap_or(s);
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&amp;", "&")
}

/// The items of an RSS feed, newest first as the feed has them.
pub fn feed(xml: &str) -> Vec<News> {
    xml.split("<item>")
        .skip(1)
        .filter_map(|item| {
            let title = unescape(between(item, "<title>", "</title>")?);
            let link = unescape(between(item, "<link>", "</link>").unwrap_or(""));
            let at = between(item, "<pubDate>", "</pubDate>")
                .and_then(|d| chrono::DateTime::parse_from_rfc2822(d.trim()).ok())
                .map(|d| d.timestamp_millis().max(0) as u64)
                .unwrap_or(0);
            Some(News { title, link, at })
        })
        .collect()
}

/// The last `starting full system upgrade` in pacman's log.
pub fn last_upgrade(log: &str) -> Option<u64> {
    let line = log.lines().rev().find(|l| l.contains("starting full system upgrade"))?;
    let stamp = between(line, "[", "]")?;
    chrono::DateTime::parse_from_str(stamp, "%Y-%m-%dT%H:%M:%S%z").ok().map(|d| d.timestamp_millis().max(0) as u64)
}

pub struct Arch {
    /// Where the copy of the sync databases is kept.
    pub db: PathBuf,
}

/// The account's home, as the password database states it: a unit is given a clean environment, and an AUR
/// helper keeps its cache under the home.
fn home() -> Option<String> {
    if let Some(h) = std::env::var_os("HOME") {
        return Some(h.to_string_lossy().into_owned());
    }
    // SAFETY: getpwuid's record is read at once, before anything else can call it.
    unsafe {
        let pw = libc::getpwuid(libc::getuid());
        if pw.is_null() || (*pw).pw_dir.is_null() {
            return None;
        }
        Some(std::ffi::CStr::from_ptr((*pw).pw_dir).to_string_lossy().into_owned())
    }
}

async fn run(program: &str, args: &[&str]) -> Result<String, String> {
    let mut command = Command::new(program);
    command.args(args).env("LC_ALL", "C").kill_on_drop(true);
    if std::env::var_os("PATH").is_none() {
        command.env("PATH", "/usr/local/bin:/usr/bin:/bin");
    }
    if let Some(h) = home() {
        command.env("HOME", h);
    }
    let out = tokio::time::timeout(WAIT, command.output())
        .await
        .map_err(|_| format!("{program} took longer than {WAIT:?}"))?
        .map_err(|e| format!("{program} does not run: {e}"))?;
    // pacman -Qu and yay -Qua end with 1 when nothing waits.
    if out.status.success() || out.status.code() == Some(1) {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(format!("{program}: {}", err.lines().find(|l| !l.trim().is_empty()).unwrap_or("failed")))
    }
}

fn found(program: &str) -> bool {
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d.join(program).is_file()))
        .unwrap_or(false)
        || Path::new("/usr/bin").join(program).is_file()
}

#[async_trait]
impl System for Arch {
    async fn repo(&self, sync: bool) -> Result<Vec<Package>, String> {
        std::fs::create_dir_all(&self.db).map_err(|e| format!("{}: {e}", self.db.display()))?;
        let local = self.db.join("local");
        if std::fs::symlink_metadata(&local).is_err() {
            std::os::unix::fs::symlink(Path::new(PACMAN_DB).join("local"), &local).map_err(|e| format!("{}: {e}", local.display()))?;
        }
        // The copy starts from the system's databases, so that a sync fetches only what changed.
        let copy = self.db.join("sync");
        if !copy.exists() {
            std::fs::create_dir_all(&copy).map_err(|e| format!("{}: {e}", copy.display()))?;
            if let Ok(entries) = std::fs::read_dir(Path::new(PACMAN_DB).join("sync")) {
                for e in entries.flatten() {
                    if e.path().extension().is_some_and(|x| x == "db") {
                        let _ = std::fs::copy(e.path(), copy.join(e.file_name()));
                    }
                }
            }
        }
        let db = self.db.to_string_lossy().into_owned();
        if sync {
            run("fakeroot", &["--", "pacman", "-Sy", "--dbpath", &db, "--logfile", "/dev/null"]).await?;
        }
        let list = run("pacman", &["-Qu", "--dbpath", &db]).await?;
        let repos = run("pacman", &["-Sl", "--dbpath", &db]).await.unwrap_or_default();
        let repo_of = |name: &str| {
            repos
                .lines()
                .find(|l| l.split_whitespace().nth(1) == Some(name))
                .and_then(|l| l.split_whitespace().next())
                .unwrap_or("")
                .to_string()
        };
        Ok(pending(&list, repo_of))
    }

    async fn aur(&self) -> Option<Result<Vec<Package>, String>> {
        let helper = self.helper()?;
        Some(run(&helper, &["-Qua"]).await.map(|t| pending(&t, |_| "aur".into())))
    }

    async fn news(&self) -> Result<Vec<News>, String> {
        tokio::task::spawn_blocking(|| {
            let body = ureq::get(NEWS)
                .timeout(Duration::from_secs(20))
                .call()
                .map_err(|e| format!("the news: {e}"))?
                .into_string()
                .map_err(|e| format!("the news: {e}"))?;
            Ok(feed(&body))
        })
        .await
        .map_err(|e| e.to_string())?
    }

    fn kernel(&self) -> Kernel {
        let running = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default().trim().to_string();
        let reboot = !running.is_empty() && !Path::new("/usr/lib/modules").join(&running).exists();
        Kernel { running, reboot }
    }

    fn last_upgrade(&self) -> Option<u64> {
        last_upgrade(&std::fs::read_to_string(PACMAN_LOG).ok()?)
    }

    fn busy(&self) -> bool {
        Path::new(PACMAN_DB).join("db.lck").exists()
    }

    fn installed_at(&self) -> Option<std::time::SystemTime> {
        std::fs::metadata(Path::new(PACMAN_DB).join("local")).and_then(|m| m.modified()).ok()
    }

    fn helper(&self) -> Option<String> {
        ["yay", "paru"].into_iter().find(|p| found(p)).map(str::to_string)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_waits() {
        let p = pending("linux 6.18.1-1 -> 6.18.2-1\nfirefox 140.0-1 -> 141.0-1\nwarning: something\n", |n| if n == "linux" { "core".into() } else { "extra".into() });
        assert_eq!(p.len(), 2);
        assert_eq!(p[0], Package { name: "linux".into(), from: "6.18.1-1".into(), to: "6.18.2-1".into(), repo: "core".into() });
    }

    #[test]
    fn reads_the_feed() {
        let xml = "<rss><channel><title>Arch</title><item><title>Manual &amp; intervention</title><link>https://archlinux.org/news/x/</link><pubDate>Mon, 07 Dec 2026 10:00:00 +0000</pubDate></item><item><title>Older</title><link>l</link><pubDate>bad</pubDate></item></channel></rss>";
        let n = feed(xml);
        assert_eq!(n.len(), 2);
        assert_eq!(n[0].title, "Manual & intervention");
        assert!(n[0].at > 0);
        assert_eq!(n[1].at, 0);
    }

    #[test]
    fn reads_the_last_upgrade() {
        let log = "[2026-12-01T10:00:00+0100] [PACMAN] starting full system upgrade\n[2026-12-07T23:52:46+0100] [PACMAN] starting full system upgrade\n[2026-12-08T01:00:00+0100] [ALPM] installed x\n";
        assert_eq!(last_upgrade(log), Some(1796683966000));
    }
}
