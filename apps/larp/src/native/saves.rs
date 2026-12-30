//! One game at a time with the same saves: the classic version holds the file the native one does (`native/`'s `system/alone.rs`), so whichever begins
//! second gives way. Two would each write what they know over what the other one wrote.

use std::fs::File;
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};

/// The game before this one may just be about to end.
const ENDS: Duration = Duration::from_secs(16);

/// Waits until nobody else plays with the saves of the game in this folder. From then on nobody else can for as long as this process lives. An error:
/// somebody does.
pub(crate) fn alone(game: &Path) -> Result<()> {
    static HELD: OnceLock<File> = OnceLock::new();
    let config = larp_core::Config::load()?;
    let title = game.parent().unwrap_or(Path::new("."));
    let settings = crate::translate::settings_path(&config, &[title.to_owned()]);
    let Some(folder) = settings.parent() else { return Ok(()) };
    if let Some(file) = held(folder, ENDS)? {
        let _ = HELD.set(file);
    }
    Ok(())
}

/// `None`: nobody can say, which has nothing to do with another game and is no reason not to play.
fn held(folder: &Path, ends: Duration) -> Result<Option<File>> {
    const ACCESS_DENIED: i32 = 5;
    const SHARING_VIOLATION: i32 = 32;
    const DELETE_ON_CLOSE: u32 = 0x0400_0000;
    let began = Instant::now();
    let _ = std::fs::create_dir_all(folder);
    loop {
        let taken = File::options().write(true).create(true).truncate(true).share_mode(0).custom_flags(DELETE_ON_CLOSE).open(folder.join("playing"));
        let why = match taken {
            Ok(file) => return Ok(Some(file)),
            Err(why) => why,
        };
        // (Access is denied to one that is just going away.)
        let over = began.elapsed() >= ends;
        match why.raw_os_error() {
            Some(SHARING_VIOLATION) if over => bail!("the game is running already with the saves in {}: close it first", folder.display()),
            Some(SHARING_VIOLATION) => {}
            Some(ACCESS_DENIED) if !over => {}
            _ => {
                tracing::warn!("saves: nobody can say whether the game runs already: {}: {why}", folder.display());
                return Ok(None);
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::Scratch;
    use super::*;

    #[test]
    fn only_one_at_a_time_and_nothing_stays_behind() {
        let at = Scratch::new("saves");
        let folder = at.0.join("7952987A");
        let first = held(&folder, Duration::ZERO).unwrap().unwrap();
        assert!(held(&folder, Duration::from_millis(250)).unwrap_err().to_string().contains("running already"));
        // One that is about to end is waited for.
        let ends = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(first);
        });
        drop(held(&folder, Duration::from_secs(20)).unwrap().unwrap());
        ends.join().unwrap();
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
        // A folder that cannot be is no reason not to play.
        std::fs::write(at.0.join("file"), b"").unwrap();
        assert!(held(&at.0.join("file"), Duration::ZERO).unwrap().is_none());
    }
}
