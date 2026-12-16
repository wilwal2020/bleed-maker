//! Looks on GitHub for a newer version, and puts it in place of this one when asked. Only
//! the newest version number is asked for: nothing about the user or their files is sent.

use std::{
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, Sender, channel},
    thread,
};

use eframe::egui::{self, Button, RichText, Ui};

use crate::ai_http::{Stop, request};

const LATEST: &str = "https://api.github.com/repos/wilwal2020/bleed-maker/releases/latest";
/// The name of the program in each release.
const ASSET: &str = "Bleed-Maker.exe";

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    url: String,
    size: usize,
}

enum State {
    Quiet,
    Newer(Release),
    Downloading(String),
    /// In place, and used from the next start on.
    Ready(String),
    Failed(String),
}

enum News {
    Found(Option<Release>),
    Installed(Result<String, String>),
}

pub struct Updates {
    state: State,
    tell: Sender<News>,
    news: Receiver<News>,
    ctx: egui::Context,
}

/// Whether version `a` is newer than `b`, both like 1.12.0.
fn is_newer(a: &str, b: &str) -> bool {
    let numbers = |v: &str| v.trim_start_matches(['v', 'V']).split('.').map(|n| n.trim().parse::<u32>().unwrap_or(0)).collect::<Vec<_>>();
    numbers(a) > numbers(b)
}

/// The release in GitHub's answer, if it is newer than `now` and has the program.
fn newer_in(answer: &[u8], now: &str) -> Result<Option<Release>, String> {
    let release: serde_json::Value = serde_json::from_slice(answer).map_err(|_| "GitHub's answer couldn't be read".to_string())?;
    let version = release["tag_name"].as_str().unwrap_or_default().trim_start_matches(['v', 'V']).to_owned();
    if version.is_empty() || !is_newer(&version, now) {
        return Ok(None);
    }
    let assets = release["assets"].as_array().map(Vec::as_slice).unwrap_or_default();
    let Some(asset) = assets.iter().find(|asset| asset["name"].as_str() == Some(ASSET)) else { return Ok(None) };
    let url = asset["browser_download_url"].as_str().unwrap_or_default();
    if !url.starts_with("https://github.com/") {
        return Ok(None);
    }
    Ok(Some(Release { version, url: url.into(), size: asset["size"].as_u64().unwrap_or(0) as usize }))
}

fn latest() -> Result<Option<Release>, String> {
    let stop = Stop::default();
    let headers = "Accept: application/vnd.github+json\r\n";
    let (status, answer) = request("GET", LATEST, headers, &[], 30, &stop, stop.round()).map_err(|_| "GitHub didn't answer".to_string())?;
    if status != 200 {
        return Err(format!("GitHub answered {status}"));
    }
    newer_in(&answer, env!("CARGO_PKG_VERSION"))
}

/// Where the old program is put while the new one takes its place.
fn old_place(exe: &Path) -> PathBuf {
    let mut name = exe.as_os_str().to_owned();
    name.push(".old");
    PathBuf::from(name)
}

/// Puts the new program in place of `exe`. Windows lets a running program be renamed, so this
/// one goes aside, and is thrown away at the next start.
fn put_in_place(exe: &Path, program: &[u8]) -> Result<(), String> {
    let failed = |why: std::io::Error| format!("The new version couldn't be put in place ({why}). Download it from GitHub instead");
    let mut new = exe.as_os_str().to_owned();
    new.push(".new");
    let (new, old) = (PathBuf::from(new), old_place(exe));
    std::fs::write(&new, program).map_err(failed)?;
    let _ = std::fs::remove_file(&old);
    if let Err(why) = std::fs::rename(exe, &old) {
        let _ = std::fs::remove_file(&new);
        return Err(failed(why));
    }
    if let Err(why) = std::fs::rename(&new, exe) {
        let _ = std::fs::rename(&old, exe);
        let _ = std::fs::remove_file(&new);
        return Err(failed(why));
    }
    Ok(())
}

fn install(release: &Release) -> Result<String, String> {
    let stop = Stop::default();
    let (status, program) = request("GET", &release.url, "Accept: application/octet-stream\r\n", &[], 300, &stop, stop.round())
        .map_err(|_| "The download stopped. Try again later".to_string())?;
    // Only a whole Windows program, as large as GitHub said.
    let whole = status == 200 && program.starts_with(b"MZ") && (release.size == 0 || program.len() == release.size);
    if !whole {
        return Err("The download wasn't complete. Try again later".into());
    }
    let exe = std::env::current_exe().map_err(|why| why.to_string())?;
    put_in_place(&exe, &program)?;
    Ok(release.version.clone())
}

impl Updates {
    pub fn new(ctx: &egui::Context) -> Self {
        let (tell, news) = channel();
        Self { state: State::Quiet, tell, news, ctx: ctx.clone() }
    }

    fn start(&self, work: impl FnOnce() -> News + Send + 'static) {
        let (tell, ctx) = (self.tell.clone(), self.ctx.clone());
        thread::spawn(move || {
            let _ = tell.send(work());
            ctx.request_repaint();
        });
    }

    /// Asks GitHub for the newest version, next to the window. Also throws away what the
    /// last update left.
    pub fn look(&mut self) {
        if let Ok(exe) = std::env::current_exe() {
            let _ = std::fs::remove_file(old_place(&exe));
        }
        // Failing quietly: the app works the same without it.
        self.start(|| News::Found(crate::worker::unless_it_breaks(latest).ok().flatten()));
    }

    fn take(&mut self) {
        while let Ok(news) = self.news.try_recv() {
            self.state = match news {
                News::Found(Some(release)) => State::Newer(release),
                News::Found(None) => State::Quiet,
                News::Installed(Ok(version)) => State::Ready(version),
                News::Installed(Err(why)) => State::Failed(why),
            };
        }
    }

    /// The button in the header, right to left, if there is something to tell.
    pub fn button(&mut self, ui: &mut Ui) {
        self.take();
        match &self.state {
            State::Quiet => {}
            State::Newer(release) => {
                let text = format!("Update to {}", release.version);
                let about = "Downloads the new version from GitHub and puts it in place of this one. \
                             See What's new after it starts for what changed";
                if ui.add(crate::parts::primary(ui, &text)).on_hover_text(about).clicked() {
                    let release = release.clone();
                    self.state = State::Downloading(release.version.clone());
                    self.start(move || News::Installed(crate::worker::unless_it_breaks(|| install(&release))));
                }
            }
            State::Downloading(version) => {
                ui.label(RichText::new(format!("Downloading {version}…")).weak());
                ui.spinner();
            }
            State::Ready(version) => {
                let about = "Closes Bleed Maker and opens the new version. Files in the list close, so save them first. \
                             Or just keep working: the new version starts the next time";
                if ui.add(crate::parts::primary(ui, &format!("Restart for {version}"))).on_hover_text(about).clicked() {
                    if let Ok(exe) = std::env::current_exe()
                        && std::process::Command::new(exe).spawn().is_ok()
                    {
                        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
            }
            State::Failed(why) => {
                let why = why.clone();
                if ui.add(Button::new("Update failed")).on_hover_text(format!("{why}. Click to try again")).clicked() {
                    self.state = State::Quiet;
                    self.look();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newer_versions_are_found() {
        assert!(is_newer("1.12.1", "1.12.0"));
        assert!(is_newer("v1.13.0", "1.12.9"));
        assert!(is_newer("2.0.0", "1.99.99"));
        assert!(!is_newer("1.12.0", "1.12.0"));
        assert!(!is_newer("1.9.1", "1.12.0"));
        let answer = br#"{"tag_name": "v9.0.0", "assets": [
            {"name": "other.zip", "browser_download_url": "https://github.com/x/other.zip", "size": 5},
            {"name": "Bleed-Maker.exe", "browser_download_url": "https://github.com/wilwal2020/bleed-maker/releases/download/v9.0.0/Bleed-Maker.exe", "size": 1234}]}"#;
        let found = newer_in(answer, "1.12.0").unwrap().unwrap();
        assert_eq!((found.version.as_str(), found.size), ("9.0.0", 1234));
        assert!(found.url.ends_with("v9.0.0/Bleed-Maker.exe"));
        assert_eq!(newer_in(answer, "9.0.0").unwrap(), None);
        // Only from GitHub itself.
        let elsewhere = br#"{"tag_name": "9.0.0", "assets": [{"name": "Bleed-Maker.exe", "browser_download_url": "https://example.com/x.exe"}]}"#;
        assert_eq!(newer_in(elsewhere, "1.0.0").unwrap(), None);
    }

    /// Asks the real GitHub, as if this were a very old version.
    #[test]
    #[ignore = "asks GitHub"]
    fn github_tells_the_newest_version() {
        let stop = Stop::default();
        let (status, answer) = request("GET", LATEST, "Accept: application/vnd.github+json\r\n", &[], 30, &stop, stop.round()).unwrap();
        let release = newer_in(&answer, "0.0.1").unwrap().unwrap();
        println!("status {status}: {release:?}");
        let (status, program) = request("GET", &release.url, "Accept: application/octet-stream\r\n", &[], 300, &stop, stop.round()).unwrap();
        println!("download {status}: {} bytes, program: {}", program.len(), program.starts_with(b"MZ"));
        assert!(status == 200 && program.len() == release.size && program.starts_with(b"MZ"));
    }

    #[test]
    fn the_new_program_takes_the_place_of_the_old() {
        let folder = std::env::temp_dir().join(format!("bleed maker update test {}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let exe = folder.join("Bleed Maker.exe");
        std::fs::write(&exe, b"MZ old").unwrap();
        put_in_place(&exe, b"MZ new").unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"MZ new");
        assert_eq!(std::fs::read(old_place(&exe)).unwrap(), b"MZ old");
        // Again, with the old one of last time still there.
        put_in_place(&exe, b"MZ newer").unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"MZ newer");
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
