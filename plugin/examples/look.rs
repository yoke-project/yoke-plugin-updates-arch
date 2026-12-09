//! Looks at the system once, as the Plugin does, and prints what it found: `cargo run --example look <dir>`.
use updates::arch::{Arch, System};
#[tokio::main]
async fn main() {
    let dir = std::env::args().nth(1).unwrap_or_else(|| std::env::temp_dir().join("updates-look").to_string_lossy().into_owned());
    let a = Arch { db: std::path::PathBuf::from(dir).join("db") };
    let repo = a.repo(true).await;
    println!("repo: {:?}", repo.as_ref().map(|r| (r.len(), r.iter().take(3).collect::<Vec<_>>())));
    let aur = a.aur().await;
    println!("aur ({:?}): {:?}", a.helper(), aur.as_ref().map(|r| r.as_ref().map(|r| r.len())));
    println!("news: {:?}", a.news().await.map(|n| n.into_iter().take(2).collect::<Vec<_>>()));
    println!("kernel: {:?}; last upgrade: {:?}; busy: {}", a.kernel(), a.last_upgrade(), a.busy());
}
