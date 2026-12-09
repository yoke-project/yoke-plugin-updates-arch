//! The Plugin against a system of its own, and a recorder for the Core.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::Value;
use updates::arch::{Kernel, News, Package, System};
use updates::plugin::*;
use yoke_sdk::plugin::{Command, Outcome, Question};

#[derive(Default)]
struct Core {
    said: Mutex<Vec<String>>,
}

impl Core {
    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.said.lock().unwrap())
    }
}

impl Acts for Core {
    async fn answer(&self, _q: &Question, payload: Vec<u8>) -> Result<(), yoke_sdk::base::Error> {
        self.said.lock().unwrap().push(format!("answer {}", String::from_utf8_lossy(&payload)));
        Ok(())
    }
    async fn fail(&self, _q: &Question, code: &str, message: &str) -> Result<(), yoke_sdk::base::Error> {
        self.said.lock().unwrap().push(format!("fail {code}: {message}"));
        Ok(())
    }
    async fn ack(&self, _c: &Command, outcome: Outcome, line: &str) -> Result<(), yoke_sdk::base::Error> {
        self.said.lock().unwrap().push(format!("ack {outcome:?} {line}"));
        Ok(())
    }
    async fn emit(&self, stream: &str, payload: Vec<u8>) -> Result<(), yoke_sdk::base::Error> {
        self.said.lock().unwrap().push(format!("emit {stream} {}", String::from_utf8_lossy(&payload)));
        Ok(())
    }
    async fn report(&self, occurrence: &str, severity: u8, line: &str, _detail: Value) -> Result<(), yoke_sdk::base::Error> {
        self.said.lock().unwrap().push(format!("report {occurrence} {severity} {line}"));
        Ok(())
    }
}

#[derive(Default)]
struct Fake {
    repo: Mutex<Vec<Package>>,
    news: Mutex<Vec<News>>,
    reboot: Mutex<bool>,
}

fn pkg(name: &str, to: &str) -> Package {
    Package { name: name.into(), from: "1".into(), to: to.into(), repo: "extra".into() }
}

#[async_trait]
impl System for Fake {
    async fn repo(&self, _sync: bool) -> Result<Vec<Package>, String> {
        Ok(self.repo.lock().unwrap().clone())
    }
    async fn aur(&self) -> Option<Result<Vec<Package>, String>> {
        Some(Ok(vec![Package { name: "yay".into(), from: "1".into(), to: "2".into(), repo: "aur".into() }]))
    }
    async fn news(&self) -> Result<Vec<News>, String> {
        Ok(self.news.lock().unwrap().clone())
    }
    fn kernel(&self) -> Kernel {
        Kernel { running: "6.18".into(), reboot: *self.reboot.lock().unwrap() }
    }
    fn last_upgrade(&self) -> Option<u64> {
        Some(5)
    }
    fn busy(&self) -> bool {
        false
    }
    fn installed_at(&self) -> Option<std::time::SystemTime> {
        None
    }
    fn helper(&self) -> Option<String> {
        Some("yay".into())
    }
}

fn reports(said: Vec<String>) -> Vec<String> {
    said.into_iter().filter(|s| s.starts_with("report")).collect()
}

#[tokio::test]
async fn what_is_new_is_told_once() {
    let fake = Arc::new(Fake::default());
    *fake.repo.lock().unwrap() = vec![pkg("firefox", "2")];
    *fake.news.lock().unwrap() = vec![News { title: "Old".into(), link: "l".into(), at: 100 }];
    let p = Updates::new(fake.clone(), None);
    let core = Core::default();
    p.look(&core, true).await.unwrap();
    assert_eq!(reports(core.take()), ["report updates.available 10 2 updates are available"]);
    let s = p.status();
    assert_eq!(s["count"], 2);
    assert_eq!(s["packages"][0]["name"], "firefox");
    assert_eq!(s["aur"][0]["repo"], "aur");
    assert_eq!(s["news"][0]["title"], "Old");
    // Nothing new: nothing told.
    p.look(&core, true).await.unwrap();
    assert!(reports(core.take()).is_empty());
    // A new version, news and a new kernel.
    *fake.repo.lock().unwrap() = vec![pkg("firefox", "3")];
    fake.news.lock().unwrap().insert(0, News { title: "Manual intervention".into(), link: "l".into(), at: 200 });
    *fake.reboot.lock().unwrap() = true;
    p.look(&core, true).await.unwrap();
    assert_eq!(
        reports(core.take()),
        [
            "report updates.news 30 Arch Linux news: Manual intervention",
            "report updates.available 10 2 updates are available",
            "report updates.reboot 30 a new kernel was installed: restart to leave 6.18",
        ]
    );
    assert_eq!(p.status()["reboot"], true);
}

#[tokio::test]
async fn the_stream_says_it_looks() {
    let fake = Arc::new(Fake::default());
    let p = Updates::new(fake, None);
    let core = Core::default();
    p.activated(&core, STATUS).await.unwrap();
    p.look(&core, false).await.unwrap();
    let said: Vec<String> = core.take().into_iter().filter(|s| s.starts_with("emit")).collect();
    assert_eq!(said.len(), 3);
    assert!(said[1].contains("\"checking\":true"));
    assert!(said[2].contains("\"checking\":false") && said[2].contains("\"checked_at\":null"));
}
