//! Mails that tell of a WeTransfer download: the link, and what the sender wrote with it. The
//! files are downloaded in the browser, and come in from the Downloads folder once they are there.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant, SystemTime},
};

use crate::{image_file::is_usable, mail::Mail, zip};

/// What a mail says about a download.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Transfer {
    pub link: String,
    /// How many files and how large, in the words of the mail.
    pub about: String,
    /// The date the sender wrote, such as 23122026.
    pub date: Option<String>,
    /// The names of the files that are listed.
    pub names: Vec<String>,
}

/// Without letters that can't be seen, which WeTransfer puts in names.
fn plain(text: &str) -> String {
    text.chars().filter(|c| !matches!(c, '\u{200B}'..='\u{200F}' | '\u{2060}' | '\u{FEFF}' | '\u{AD}')).collect()
}

/// Whether this is a date such as 23122026.
pub fn is_date(text: &str) -> bool {
    let part = |from: usize, to: usize| text.get(from..to).and_then(|part| part.parse::<u32>().ok()).unwrap_or(0);
    let digits = text.len() == 8 && text.bytes().all(|b| b.is_ascii_digit());
    digits && (1..=31).contains(&part(0, 2)) && (1..=12).contains(&part(2, 4)) && (2000..2100).contains(&part(4, 8))
}

/// A date at the start of a line, unless that is the name of a file.
fn date_in(text: &str) -> Option<String> {
    let dates = text.lines().map(str::trim).filter(|line| !is_usable(Path::new(line))).filter_map(|line| {
        let end = line.find(|c: char| !c.is_ascii_digit()).unwrap_or(line.len());
        is_date(&line[..end]).then(|| line[..end].to_owned())
    });
    dates.into_iter().next()
}

/// Links only go to WeTransfer itself.
fn link_in(text: &str) -> Option<String> {
    const STARTS: [&str; 3] = ["https://wetransfer.com/downloads/", "https://www.wetransfer.com/downloads/", "https://we.tl/t-"];
    let start = STARTS.iter().filter_map(|start| text.find(start)).min()?;
    let link: String = text[start..].chars().take_while(|c| c.is_ascii_graphic() && !matches!(c, '<' | '>' | '"' | '\'' | ')' | ']' | '\\')).collect();
    Some(link)
}

/// The download a mail tells of, if it does.
pub fn find(text: &str) -> Option<Transfer> {
    let text = plain(text);
    let link = link_in(&text)?;
    let lines = || text.lines().map(str::trim);
    let has_size = |line: &&str| [" KB", " MB", " GB"].iter().any(|unit| line.contains(unit)) && line.contains(',') && line.starts_with(|c: char| c.is_ascii_digit());
    let about = lines().find(has_size).map(|line| line.split('•').next().unwrap_or(line).trim().to_owned()).unwrap_or_default();
    let names = lines().filter(|line| !line.contains("://") && !line.contains('@') && is_usable(Path::new(line))).map(str::to_owned).collect();
    Some(Transfer { link, about, date: date_in(&text), names })
}

/// The words of mails that were read since the app was opened, with the date in them.
static READ: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

/// Keeps what a mail says, for the files it tells of.
pub fn remember(mail: &Mail) {
    let mut text = plain(&mail.text);
    mail.parts.iter().for_each(|part| text += &format!("\n{}", part.name));
    if let Some(date) = date_in(&plain(&mail.text)) {
        READ.lock().unwrap_or_else(|broken| broken.into_inner()).push((text, date));
    }
}

/// The date in the last mail that names any of these files.
pub fn date_for(files: &[PathBuf]) -> Option<String> {
    let all = READ.lock().unwrap_or_else(|broken| broken.into_inner());
    let names: Vec<String> = files.iter().map(|file| plain(&crate::parts::file_name(file))).collect();
    all.iter().rev().find(|(text, _)| text.lines().any(|line| names.iter().any(|name| line.trim() == name))).map(|(_, date)| date.clone())
}

/// The date in the names of these files, or else of the zip file or the folder they are in.
/// None if there is more than one, as it isn't known which of them it is then.
pub fn date_in_names(files: &[PathBuf]) -> Option<String> {
    let in_name = |file: &Path| {
        let name = crate::parts::file_name(file);
        name.split(|c: char| !c.is_ascii_digit()).find(|part| is_date(part)).map(str::to_owned)
    };
    let only = |dates: Vec<String>| dates.first().filter(|first| dates.iter().all(|date| date == *first)).cloned();
    let home = |file: &PathBuf| zip::taken_from(file).unwrap_or_else(|| file.clone());
    let files_say = only(files.iter().filter_map(|file| in_name(file)).collect());
    let zips_say = || only(files.iter().filter_map(|file| in_name(&home(file))).collect());
    let folders_say = || only(files.iter().filter_map(|file| in_name(home(file).parent()?)).collect());
    files_say.or_else(zips_say).or_else(folders_say)
}

/// Today, such as 23122026.
pub fn today() -> String {
    let today = crate::ai_mode::today();
    today.split('-').rev().collect()
}

// ------------------------------------------------------------------ the folder

/// Where the browser puts what it downloads.
pub fn downloads() -> PathBuf {
    use windows_sys::Win32::{
        System::Com::CoTaskMemFree,
        UI::Shell::{FOLDERID_Downloads, SHGetKnownFolderPath},
    };
    let mut text = std::ptr::null_mut();
    // SAFETY: gives a text that ends with a zero, which is freed after copying.
    let found = unsafe {
        let found = SHGetKnownFolderPath(&FOLDERID_Downloads, 0, std::ptr::null_mut(), &mut text) == 0;
        let path = found.then(|| {
            let length = (0..).take_while(|&i| *text.add(i) != 0).count();
            String::from_utf16_lossy(std::slice::from_raw_parts(text, length))
        });
        CoTaskMemFree(text.cast());
        path
    };
    found.map_or_else(|| PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default()).join("Downloads"), PathBuf::from)
}

type Seen = HashMap<PathBuf, (u64, SystemTime)>;

/// Looks for a download in a folder. What was there before doesn't count.
pub struct Watch {
    folder: PathBuf,
    names: Vec<String>,
    before: Seen,
    last: Seen,
}

impl Watch {
    pub fn new(folder: PathBuf, transfer: &Transfer) -> Self {
        let mut watch = Self { folder, names: transfer.names.clone(), before: Seen::new(), last: Seen::new() };
        watch.before = watch.files();
        watch
    }

    /// The files in the folder that can be from WeTransfer, how large they are and when they
    /// were changed.
    fn files(&self) -> Seen {
        let Ok(all) = std::fs::read_dir(&self.folder) else { return Seen::new() };
        let is_wanted = |file: &Path| {
            let name = crate::parts::file_name(file);
            zip::is_zip(file) && name.to_lowercase().starts_with("wetransfer") || self.names.contains(&plain(&name))
        };
        // Firefox keeps an empty file under the name until it is all there.
        let is_whole = |file: &Path| !file.with_file_name(format!("{}.part", crate::parts::file_name(file))).exists();
        let one = |entry: std::fs::DirEntry| {
            let file = entry.path();
            let about = entry.metadata().ok().filter(|about| about.is_file() && about.len() > 0)?;
            (is_wanted(&file) && is_whole(&file)).then(|| Some((file, (about.len(), about.modified().ok()?)))).flatten()
        };
        all.flatten().filter_map(one).collect()
    }

    /// The new files that didn't change since this was asked last.
    pub fn look(&mut self) -> Vec<PathBuf> {
        let now = self.files();
        let ready = |file: &&PathBuf| self.before.get(*file) != now.get(*file) && self.last.get(*file) == now.get(*file);
        let mut found: Vec<PathBuf> = now.keys().filter(ready).cloned().collect();
        found.sort();
        self.last = now;
        found
    }

    /// Waits for the download, for an hour at most. Stops when `wanted` says so.
    pub fn wait(mut self, wanted: impl Fn() -> bool) -> Vec<PathBuf> {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(3600) && wanted() {
            std::thread::sleep(Duration::from_millis(1500));
            let found = self.look();
            if !found.is_empty() {
                return found;
            }
        }
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIL: &str = "ola@example.com har sendt deg Fjell\u{200B}.ai\r\n9 filer, 379 MB til sammen • Utløper 27 januar, 2027\r\n\
        24122026 - Skolen\r\n <https://wetransfer.com/downloads/abc123/def?t_exp=1&t_s=x> Last ned filene dine\r\n9 filer\r\n\
        01257U Fjell\u{200B}.ai\r\n10.4 MB\r\nHavet\u{200B}.ai\r\n+ 3 flere filer\r\n<https://wetransfer.com/help-center>";

    #[test]
    fn downloads_are_found_in_mails() {
        let found = find(MAIL).unwrap();
        assert_eq!(found.link, "https://wetransfer.com/downloads/abc123/def?t_exp=1&t_s=x");
        assert_eq!(found.about, "9 filer, 379 MB til sammen");
        assert_eq!(found.date.as_deref(), Some("24122026"));
        assert_eq!(found.names, ["01257U Fjell.ai", "Havet.ai"]);
        // Other links aren't opened, also when they look a lot like it.
        assert_eq!(find("https://wetransfer.com.example.com/downloads/abc https://wetransfer.com/help-center"), None);
        // A date in the name of a file isn't one that was written.
        let sent_back = "https://we.tl/t-abc\n23122026 - Ark 1 - 15 stk\u{200B}.pdf\n60 MB";
        assert_eq!(find(sent_back).unwrap().date, None);
        assert!(is_date("31122026") && !is_date("2112206") && !is_date("45122026") && !is_date("2026-12-"));
    }

    #[test]
    fn files_get_the_date_of_their_mail() {
        let mail = Mail { text: MAIL.replace("Havet", "Havet for dato").to_owned(), ..Mail::default() };
        remember(&mail);
        assert_eq!(date_for(&[PathBuf::from("x/other for dato.ai"), PathBuf::from("x/Havet for dato.ai")]).as_deref(), Some("24122026"));
        assert_eq!(date_for(&[PathBuf::from("x/dato.ai")]), None);
    }

    #[test]
    fn dates_are_found_in_names() {
        let date = |files: &[&str]| date_in_names(&files.iter().map(PathBuf::from).collect::<Vec<_>>());
        assert_eq!(date(&["C:/art/24122026 Fjell.ai", "C:/art/Havet.ai"]).as_deref(), Some("24122026"));
        assert_eq!(date(&["C:/Skolen 24122026/Fjell.ai", "C:/Skolen 24122026/Havet.ai"]).as_deref(), Some("24122026"));
        assert_eq!(date(&["C:/art/24122026 Fjell.ai", "C:/art/25122026 Havet.ai"]), None);
        assert_eq!(date(&["C:/art/order 1241220261.ai", "C:/art/99999999.ai"]), None);
        assert!(is_date(&today()));
    }

    #[test]
    fn a_download_is_seen_once_it_is_whole() {
        let folder = std::env::temp_dir().join(format!("bleed-maker-downloads-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let put = |name: &str, bytes: &[u8]| std::fs::write(folder.join(name), bytes).unwrap();
        put("wetransfer_old.zip", b"old");
        let mut watch = Watch::new(folder.clone(), &find(MAIL).unwrap());
        assert!(watch.look().is_empty() && watch.look().is_empty());
        put("wetransfer_new.zip", b"ha");
        put("something else.zip", b"other");
        assert!(watch.look().is_empty(), "it can still grow");
        put("wetransfer_new.zip", b"half and more");
        assert!(watch.look().is_empty(), "it did");
        assert_eq!(watch.look(), [folder.join("wetransfer_new.zip")]);
        // A single file comes without a zip file around it.
        let mut watch = Watch::new(folder.clone(), &find(MAIL).unwrap());
        put("Havet.ai", b"%PDF");
        assert!(watch.look().is_empty());
        assert_eq!(watch.look(), [folder.join("Havet.ai")]);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
