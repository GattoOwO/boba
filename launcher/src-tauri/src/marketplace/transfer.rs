//! How a mod's file gets here. Either the launcher downloads it, or the player
//! saves it from the source's page and the launcher finds it in the Downloads
//! folder. Where the source tells a SHA-256, no other file is ever installed.

use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File},
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{RecvTimeoutError, sync_channel},
    },
    thread,
    time::{Duration, Instant, SystemTime},
};

use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};

use super::{
    fetch::{FetchError, Http, Opened},
    text::is_mod_file,
    types::{Candidate, ModFile, ModKey, hex},
};

/// A mod's file is never this large; its unpacked size has the same limit.
pub const MOST_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// A download that breaks off goes on where it was, so many times.
const TRIES: usize = 4;
/// Without a byte for so long, a download is over.
const SILENCE: Duration = Duration::from_secs(30);
/// How long the launcher looks for a file that the player is to save.
pub const PATIENCE: Duration = Duration::from_secs(30 * 60);
const LOOK_AGAIN: Duration = Duration::from_secs(1);

// ---------------------------------------------------------------- cancelling --

/// The error of an install that the player stopped.
#[derive(Debug)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Cancelled")
    }
}

impl std::error::Error for Cancelled {}

static RUNNING: Mutex<BTreeMap<ModKey, Arc<AtomicBool>>> = Mutex::new(BTreeMap::new());

fn running() -> std::sync::MutexGuard<'static, BTreeMap<ModKey, Arc<AtomicBool>>> {
    RUNNING
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// One install of a mod, from the first request to the last file. There is never
/// a second one of the same mod.
pub struct Job {
    key: ModKey,
    stop: Arc<AtomicBool>,
}

impl Job {
    pub fn start(key: &ModKey) -> Result<Self> {
        let mut running = running();
        ensure!(
            !running.contains_key(key),
            "This mod is being installed already"
        );
        let stop = Arc::new(AtomicBool::new(false));
        running.insert(key.clone(), stop.clone());
        Ok(Job {
            key: key.clone(),
            stop,
        })
    }

    /// An error once the player stopped it.
    pub fn check(&self) -> Result<()> {
        if self.stop.load(Ordering::Relaxed) {
            return Err(Cancelled.into());
        }
        Ok(())
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        running().remove(&self.key);
    }
}

/// False when that mod is not being installed.
pub fn cancel(key: &ModKey) -> bool {
    match running().get(key) {
        Some(stop) => {
            stop.store(true, Ordering::Relaxed);
            true
        }
        None => false,
    }
}

// --------------------------------------------------------------- downloading --

/// Downloads `url` to `target`, which is there only when all of it is and its
/// hash is right, if one is known. Gives back the hash. `report` gets the bytes
/// so far, all bytes and bytes a second.
pub fn download(
    job: &Job,
    http: &Arc<Http>,
    url: &str,
    sha256: Option<&str>,
    target: &Path,
    report: &mut dyn FnMut(u64, Option<u64>, u64),
) -> Result<String> {
    let folder = target.parent().context("No folder to download into")?;
    fs::create_dir_all(folder)?;
    let mut file = tempfile::Builder::new()
        .prefix("download-")
        .tempfile_in(folder)
        .context("Creating the downloaded file")?;
    let mut state = State {
        hash: Sha256::new(),
        done: 0,
        total: None,
        speed: Speed::new(),
    };
    let mut tries = 0;
    loop {
        let before = state.done;
        match receive(job, http, url, &mut file, &mut state, report) {
            Ok(()) => break,
            Err(error) => {
                // (What the player or the site decided is not asked again.)
                let final_answer = error.is::<Cancelled>()
                    || error
                        .downcast_ref::<FetchError>()
                        .is_some_and(|error| !matches!(error, FetchError::Network(_)));
                // A try that got further does not count.
                tries = if state.done > before { 1 } else { tries + 1 };
                if final_answer || tries >= TRIES {
                    return Err(error);
                }
                let until = Instant::now() + Duration::from_millis(500 << tries);
                while Instant::now() < until {
                    job.check()?;
                    thread::sleep(Duration::from_millis(50));
                }
            }
        }
    }
    let hash = hex(&state.hash.finalize());
    ensure!(
        sha256.is_none_or(|sha256| sha256 == hash),
        "The download is not the file the mod's page lists (its SHA-256 differs). Nothing was installed"
    );
    ensure!(state.done > 0, "The download is empty");
    report(state.done, Some(state.done), state.speed.last);
    file.persist(target).context("Keeping the download")?;
    Ok(hash)
}

struct State {
    hash: Sha256,
    done: u64,
    total: Option<u64>,
    speed: Speed,
}

enum Part {
    Start { total: Option<u64>, resumed: bool },
    Bytes(Vec<u8>),
    End,
}

/// One connection. It is read on a thread of its own, so that a site that falls
/// silent does not hold up the player's Cancel.
fn receive(
    job: &Job,
    http: &Arc<Http>,
    url: &str,
    file: &mut tempfile::NamedTempFile,
    state: &mut State,
    report: &mut dyn FnMut(u64, Option<u64>, u64),
) -> Result<()> {
    let (send, parts) = sync_channel::<Result<Part, FetchError>>(8);
    let (http, url, from) = (http.clone(), url.to_owned(), state.done);
    thread::Builder::new()
        .name("mod-download".into())
        .spawn(move || {
            // (A closed channel: nobody waits for it any more.)
            let Opened {
                mut reader,
                total,
                resumed,
            } = match http.open(&url, from) {
                Ok(opened) => opened,
                Err(error) => {
                    let _ = send.send(Err(error));
                    return;
                }
            };
            if send.send(Ok(Part::Start { total, resumed })).is_err() {
                return;
            }
            loop {
                let mut buffer = vec![0; 1 << 16];
                let part = match reader.read(&mut buffer) {
                    Ok(0) => Ok(Part::End),
                    Ok(read) => {
                        buffer.truncate(read);
                        Ok(Part::Bytes(buffer))
                    }
                    Err(_) => Err(broke_off()),
                };
                let last = !matches!(part, Ok(Part::Bytes(_)));
                if send.send(part).is_err() || last {
                    return;
                }
            }
        })?;

    let mut heard = Instant::now();
    loop {
        job.check()?;
        let part = match parts.recv_timeout(Duration::from_millis(200)) {
            Ok(part) => part?,
            Err(RecvTimeoutError::Timeout) if heard.elapsed() < SILENCE => continue,
            Err(RecvTimeoutError::Timeout) => {
                return Err(FetchError::Network("it stopped answering".into()).into());
            }
            Err(RecvTimeoutError::Disconnected) => return Err(broke_off().into()),
        };
        heard = Instant::now();
        match part {
            Part::Start { total, resumed } => {
                ensure!(total.unwrap_or(0) <= MOST_BYTES, "The file is too large");
                if !resumed {
                    file.as_file_mut().set_len(0)?;
                    file.rewind()?;
                    state.hash = Sha256::new();
                    state.done = 0;
                }
                state.total = total;
                report(state.done, total, 0);
            }
            Part::Bytes(bytes) => {
                file.write_all(&bytes).context("Writing the download")?;
                state.done += bytes.len() as u64;
                state.hash.update(&bytes);
                ensure!(state.done <= MOST_BYTES, "The file is too large");
                if let Some(per_second) = state.speed.add(bytes.len() as u64) {
                    report(state.done, state.total, per_second);
                }
            }
            Part::End if state.total.is_none_or(|all| all == state.done) => return Ok(()),
            Part::End => return Err(broke_off().into()),
        }
    }
}

fn broke_off() -> FetchError {
    FetchError::Network("the download broke off".into())
}

/// Bytes a second, worked out four times a second.
struct Speed {
    since: Instant,
    bytes: u64,
    last: u64,
}

impl Speed {
    fn new() -> Self {
        Speed {
            since: Instant::now(),
            bytes: 0,
            last: 0,
        }
    }

    /// Some when it is time to say it.
    fn add(&mut self, bytes: u64) -> Option<u64> {
        self.bytes += bytes;
        let time = self.since.elapsed();
        if time < Duration::from_millis(250) {
            return None;
        }
        let now = (self.bytes as f64 / time.as_secs_f64()) as u64;
        self.last = if self.last == 0 {
            now
        } else {
            (self.last * 2 + now) / 3
        };
        (self.since, self.bytes) = (Instant::now(), 0);
        Some(self.last)
    }
}

pub fn hash_file(path: &Path) -> Result<String> {
    let mut file = File::open(path).with_context(|| format!("Reading {}", path.display()))?;
    let mut hash = Sha256::new();
    std::io::copy(&mut file, &mut hash).with_context(|| format!("Reading {}", path.display()))?;
    Ok(hex(&hash.finalize()))
}

// ------------------------------------------------- what the player downloads --

/// Finds the wanted file, or another one of the same mod, in the Downloads
/// folder.
pub struct Watch<'a> {
    folder: &'a Path,
    wanted: &'a ModFile,
    files: &'a [ModFile],
    since: SystemTime,
    /// Files that are not it, as they were then.
    seen: HashSet<Seen>,
    /// It may be it, and may still grow.
    doubtful: Option<Seen>,
}

type Seen = (PathBuf, u64, SystemTime);

#[derive(Debug, PartialEq)]
pub enum Arrived {
    /// A file of the mod: by its hash, or where there is none by its name.
    File(PathBuf, ModFile),
    /// A mod's file by its ending; whose it is only the player knows.
    Unknown(Candidate),
}

impl<'a> Watch<'a> {
    pub fn new(
        folder: &'a Path,
        wanted: &'a ModFile,
        files: &'a [ModFile],
        since: SystemTime,
    ) -> Self {
        Watch {
            folder,
            wanted,
            files,
            since,
            seen: HashSet::new(),
            doubtful: None,
        }
    }

    /// One look.
    pub fn look(&mut self) -> Result<Option<Arrived>> {
        // (A folder that cannot be read now may be there again in a second.)
        for entry in fs::read_dir(self.folder).into_iter().flatten().flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            let Ok(changed) = meta.modified() else {
                continue;
            };
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            // A browser's own name for a file that is not whole yet.
            let unfinished = [".crdownload", ".part", ".tmp", ".download", ".opdownload"]
                .iter()
                .any(|ending| name.to_ascii_lowercase().ends_with(ending));
            if !meta.is_file() || unfinished || meta.len() == 0 || meta.len() > MOST_BYTES {
                continue;
            }
            let named = !self.wanted.name.is_empty() && same_download(&name, &self.wanted.name);
            let new = changed >= self.since;
            if !named && !new {
                continue;
            }
            let now = (path.clone(), meta.len(), changed);
            if self.seen.contains(&now) {
                continue;
            }
            // (In use: the browser still writes it.)
            let Ok(hash) = hash_file(&path) else { continue };
            // Saved before, only the very file will do; saved since, any file of this mod is what the player chose.
            let known = |file: &&ModFile| file.sha256.as_deref() == Some(&hash);
            let found = if new {
                self.files.iter().find(known)
            } else {
                Some(self.wanted).filter(known)
            };
            if let Some(file) = found {
                return Ok(Some(Arrived::File(path, file.clone())));
            }
            let nameless = self.wanted.name.is_empty() && self.wanted.sha256.is_none();
            if !new || !(named || nameless && is_mod_file(&name)) {
                self.seen.insert(now);
                continue;
            }
            // It must have stopped growing before anything can be said of it.
            if self.doubtful.as_ref() != Some(&now) {
                self.doubtful = Some(now);
                continue;
            }
            if nameless {
                return Ok(Some(Arrived::Unknown(Candidate {
                    path,
                    name,
                    sha256: hash,
                })));
            }
            if self.wanted.sha256.is_none() {
                return Ok(Some(Arrived::File(path, self.wanted.clone())));
            }
            bail!(
                "{name} is not the file the mod's page lists (its SHA-256 differs). Nothing was installed"
            );
        }
        Ok(None)
    }

    pub fn wait(mut self, job: &Job) -> Result<Arrived> {
        let started = Instant::now();
        loop {
            job.check()?;
            if let Some(found) = self.look()? {
                return Ok(found);
            }
            ensure!(
                started.elapsed() < PATIENCE,
                "No download of this mod arrived in {}. Try again, or choose the file yourself",
                self.folder.display()
            );
            thread::sleep(LOOK_AGAIN);
        }
    }
}

/// The file of a mod that the player chose: one its page lists, by its hash.
/// Where the page tells no hash, the player's word is enough.
pub fn identify(path: &Path, wanted: &ModFile, files: &[ModFile]) -> Result<ModFile> {
    let size = fs::metadata(path)
        .with_context(|| format!("Reading {}", path.display()))?
        .len();
    ensure!(size <= MOST_BYTES, "The file is too large");
    let hash = hash_file(path)?;
    if let Some(file) = files
        .iter()
        .find(|file| file.sha256.as_deref() == Some(&hash))
    {
        return Ok(file.clone());
    }
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    ensure!(
        wanted.sha256.is_none(),
        "{name} is not one of the files the mod's page lists. To install it all the same, add it on the Mods page"
    );
    let mut file = wanted.clone();
    if file.name.is_empty() {
        file.name = name;
    }
    Ok(file)
}

/// A browser saves a second `a.zip` as `a (1).zip` (or `a(1).zip`).
fn same_download(name: &str, wanted: &str) -> bool {
    let split = |name: &str| {
        let (stem, ending) = name.rsplit_once('.').unwrap_or((name, ""));
        (stem.to_lowercase(), ending.to_lowercase())
    };
    let ((stem, ending), (own, own_ending)) = (split(name), split(wanted));
    let rest = stem.strip_prefix(&own).map(str::trim);
    ending == own_ending
        && rest.is_some_and(|rest| {
            rest.is_empty()
                || rest
                    .strip_prefix('(')
                    .and_then(|rest| rest.strip_suffix(')'))
                    .is_some_and(|number| {
                        !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())
                    })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::marketplace::types::Delivery;

    fn key(id: &str) -> ModKey {
        ModKey::new("0123456789abcdef", id)
    }

    fn sha(bytes: &[u8]) -> String {
        hex(&Sha256::digest(bytes))
    }

    fn file(name: &str, content: Option<&[u8]>) -> ModFile {
        ModFile {
            id: name.into(),
            name: name.into(),
            version: None,
            variant: String::new(),
            date: None,
            size_bytes: None,
            sha256: content.map(sha),
            delivery: Delivery::Page { url: String::new() },
            latest: true,
        }
    }

    fn is_file(arrived: Option<Arrived>, path: &Path, file: &ModFile) {
        assert_eq!(
            arrived,
            Some(Arrived::File(path.to_owned(), file.clone()))
        );
    }

    #[test]
    fn a_mod_is_installed_once_at_a_time() {
        assert!(!cancel(&key("once")));
        let job = Job::start(&key("once")).unwrap();
        assert!(Job::start(&key("once")).is_err());
        assert!(cancel(&key("once")));
        assert!(job.check().unwrap_err().is::<Cancelled>());
        drop(job);
        assert!(Job::start(&key("once")).is_ok());
    }

    #[test]
    fn the_players_download_is_found_by_its_hash() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let files = [
            file("mod.zip", Some(b"full")),
            file("mod_2.zip", Some(b"lite")),
        ];
        let ago = SystemTime::now() - Duration::from_secs(3600);
        let put = |name: &str, content: &[u8], time: Option<SystemTime>| {
            let path = dir.join(name);
            fs::write(&path, content).unwrap();
            if let Some(time) = time {
                let file = File::options().write(true).open(&path).unwrap();
                file.set_modified(time).unwrap();
            }
            path
        };
        let since = SystemTime::now() - Duration::from_secs(60);
        let mut watch = Watch::new(dir, &files[0], &files, since);
        assert!(watch.look().unwrap().is_none());
        // Others' files, one that is not whole, and an old one of another variant.
        put("holiday.zip", b"photos", None);
        put("mod.zip.crdownload", b"full", None);
        put("mod_2.zip", b"lite", Some(ago));
        assert!(watch.look().unwrap().is_none());
        assert!(watch.look().unwrap().is_none());
        // The right one, whatever the browser called it.
        let path = put("Unconfirmed.zip", b"full", None);
        is_file(watch.look().unwrap(), &path, &files[0]);
        fs::remove_file(path).unwrap();
        // The player chose another of the mod's files.
        let path = put("mod_2 (1).zip", b"lite", None);
        is_file(watch.look().unwrap(), &path, &files[1]);
    }

    #[test]
    fn an_earlier_download_of_the_same_file_is_used() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("mod (2).zip");
        fs::write(&path, b"full").unwrap();
        let files = [file("mod.zip", Some(b"full"))];
        let later = SystemTime::now() + Duration::from_secs(60);
        let found = Watch::new(tmp.path(), &files[0], &files, later)
            .look()
            .unwrap();
        is_file(found, &path, &files[0]);
    }

    #[test]
    fn a_file_of_the_right_name_and_other_content_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let chosen = tmp.path().join("mod.zip");
        fs::write(&chosen, b"something else").unwrap();
        let files = [file("mod.zip", Some(b"full"))];
        let since = SystemTime::now() - Duration::from_secs(60);
        let mut watch = Watch::new(tmp.path(), &files[0], &files, since);
        // It may still grow.
        assert!(watch.look().unwrap().is_none());
        assert!(watch.look().unwrap_err().to_string().contains("SHA-256"));
        assert!(identify(&chosen, &files[0], &files).is_err());
        // Without a hash the name has to do.
        let files = [file("mod.zip", None)];
        assert_eq!(identify(&chosen, &files[0], &files).unwrap(), files[0]);
        let mut watch = Watch::new(tmp.path(), &files[0], &files, since);
        assert!(watch.look().unwrap().is_none());
        is_file(watch.look().unwrap(), &chosen, &files[0]);
    }

    #[test]
    fn without_a_name_or_a_hash_the_player_is_asked() {
        let tmp = tempfile::tempdir().unwrap();
        let files = [file("", None)];
        let since = SystemTime::now() - Duration::from_secs(60);
        fs::write(tmp.path().join("letter.pdf"), b"x").unwrap();
        let mut watch = Watch::new(tmp.path(), &files[0], &files, since);
        assert!(watch.look().unwrap().is_none());
        assert!(watch.look().unwrap().is_none());
        let path = tmp.path().join("camp.zip");
        fs::write(&path, b"zip").unwrap();
        assert!(watch.look().unwrap().is_none());
        assert_eq!(
            watch.look().unwrap(),
            Some(Arrived::Unknown(Candidate {
                path: path.clone(),
                name: "camp.zip".into(),
                sha256: sha(b"zip"),
            }))
        );
        assert_eq!(identify(&path, &files[0], &files).unwrap().name, "camp.zip");
    }

    #[test]
    fn a_browsers_second_copy_has_the_same_name() {
        for name in ["a.zip", "A.ZIP", "a (1).zip", "a(12).zip"] {
            assert!(same_download(name, "a.zip"), "{name}");
        }
        for name in ["ab.zip", "a (x).zip", "a ().zip", "a.7z", "b.zip"] {
            assert!(!same_download(name, "a.zip"), "{name}");
        }
    }
}
