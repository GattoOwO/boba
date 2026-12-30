//! What the native program needs of the game, made once on the player's PC: `render.pack`, the engine's programs converted
//! (`native/docs/PC_RENDER.md`); and `render.pipelines`, the list of the engine's pipelines, where anybody has one ([`list`]).
//!
//! **Who makes one fills in its [`Step`]**: `make` gets a [`Task`], reads the game's files, writes the whole file to `task.out`, and says through
//! `task.tell` how far it is. It may be ended at any moment (the window's buttons end the process). What it writes to `task.work` stays there for the
//! next start to go on from; the folder is this step's, version's and game's alone, and goes when the file is whole. Everything else is done here: the
//! file gets its name only when it is whole, with a note beside it (`<file>.from`) of which game, which version of the step and which maker
//! ([`Source`]) it is from. One of another maker still runs: it is made again before play too, but the player may leave that for later.
//! From Darner's `native/making.rs` (GPL-3.0-or-later).

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use super::window::{PROGRAMS, STEPS_DONE, step_line};

/// What a step is given.
#[cfg_attr(not(feature = "native-pack"), allow(dead_code))] // (Only the step that converts reads it.)
pub(super) struct Task<'a> {
    /// The game's executable, in its folder. Its files are only read.
    pub(super) game: &'a Path,
    /// The kind of its card ([`super::card::kind`]).
    pub(super) card: &'a str,
    /// The folder with what the steps before this one made.
    pub(super) made: &'a Path,
    /// This step's own folder, kept until the file is whole.
    pub(super) work: &'a Path,
    /// The file to write.
    pub(super) out: &'a Path,
    /// The file of another maker that is there, and what that one's `make` gave back: what of it did not change can be taken over.
    pub(super) before: Option<(&'a Path, &'a str)>,
    /// So much of so much is done, by what it costs in time. (From one thread; as often as it likes.)
    pub(super) tell: &'a dyn Fn(u64, u64),
}

pub(super) struct Step {
    pub(super) file: &'static str,
    /// What the file begins with.
    tag: &'static [u8; 8],
    /// Another number where the native program cannot use the files made before: every player's is made again before the native version starts.
    /// (Any other change of the maker's shows by itself: [`Source::by`].)
    version: u32,
    /// What the window calls it (`window`'s `LABELS`).
    label: &'static str,
    /// The bytes it takes on the disk at the most, `work` included.
    room: u64,
    /// Gives back what the next maker should know of this one; it is kept behind the first line of the note.
    make: Option<fn(&Task) -> Result<String>>,
}

/// What the files are made from, and by what.
#[derive(Clone, Copy)]
pub(super) struct Source<'a> {
    /// The BLAKE3 of the game's executable, and behind a space the kind of card.
    pub(super) build: &'a str,
    /// The maker, by a digest of what in it the files come from ([`super::programs::by`]). Empty: not known, and then none counts as another.
    pub(super) by: &'a str,
}

/// What there is of a step's file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum There {
    New,
    /// Whole, and made by another version of Tequila: the native program runs with it.
    Older,
    No,
}

/// The files the native program cannot do without, in the order they are made.
pub(super) const STEPS: [Step; 1] = [
    // (The pack has 1.3 GB, and its programs lie in `work` as well until it is whole.)
    Step { file: "render.pack", tag: b"HUSTLER2", version: 1, label: PROGRAMS, room: 3 << 30, make: MAKE },
];

/// (`native-pack`: a build with the crate that converts the game's programs, `crates/larp-pack`. One without it takes a pack that is there.)
#[cfg(feature = "native-pack")]
const MAKE: Option<fn(&Task) -> Result<String>> = Some(super::programs::make);
#[cfg(not(feature = "native-pack"))]
const MAKE: Option<fn(&Task) -> Result<String>> = None;

/// The list of the engine's pipelines, which the program can do without.
pub(super) const LIST: &str = "render.pipelines";

/// Makes the list out of those of earlier runs here, `from`, and the one `tequila.exe` carries, `given` ([`super::list`]): what is made, in words.
/// Again when the first have grown by a good part since, or the other is another one; one that was put there by hand (it has no note) stays. `None`:
/// nothing new, or there is no list.
pub(super) fn list(folder: &Path, game: &Path, from: &[PathBuf], given: Option<&super::parts::Part>) -> Result<Option<String>> {
    let (to, note) = (folder.join(LIST), folder.join(format!("{LIST}.from")));
    let bytes: u64 = from.iter().filter_map(|list| std::fs::metadata(list).ok()).map(|m| m.len()).sum();
    let given_is = given.map_or("", |given| given.hash());
    let before = std::fs::read_to_string(&note).ok().and_then(|n| {
        let (bytes, given) = n.trim().split_once(' ').unwrap_or((n.trim(), ""));
        Some((bytes.parse::<u64>().ok()?, given.to_owned()))
    });
    if to.is_file() && before.is_none_or(|(before, given)| given == given_is && bytes <= before + super::prepare::LITTLE) {
        return Ok(None);
    }
    let given = given.map(|given| given.bytes()).transpose()?;
    let made = crate::native::list::make(from, given.as_deref(), Some(game), &to).or_else(|why| {
        // (One of a run's that is no list any more does not cost the player the other.)
        let Some(given) = &given else { return Err(why) };
        println!("native         the lists of earlier runs are left out: {why:#}");
        crate::native::list::make(&[], Some(given), Some(game), &to)
    });
    let Some(made) = made? else { return Ok(None) };
    super::put(&note, format!("{bytes} {given_is}").trim_end().as_bytes())?;
    let without = made.without_shadows.map_or(String::new(), |why| format!("; none for other shadow map sizes: {why}"));
    Ok(Some(format!("{} pipelines, {} of them for shadow maps of sizes no run used, {} entries unreadable{without}", made.pipelines, made.shadows, made.refused)))
}

impl Step {
    fn note(&self, folder: &Path) -> PathBuf {
        folder.join(format!("{}.from", self.file))
    }

    /// What the note says of a file of so many bytes, and behind that its maker.
    fn from(&self, source: &Source, bytes: u64) -> String {
        format!("{} {} {bytes}", source.build, self.version)
    }

    fn work(&self, folder: &Path, source: &Source) -> PathBuf {
        let name = format!("{}-{}-{}-{}", self.file, self.version, source.build.get(..16).unwrap_or(source.build), source.by);
        folder.join("making").join(name.trim_end_matches('-'))
    }

    /// The length of a file that begins as this one does.
    fn whole(&self, file: &Path) -> Option<u64> {
        use std::io::Read;
        let mut head = [0; 8];
        let mut file = std::fs::File::open(file).ok()?;
        file.read_exact(&mut head).ok()?;
        (head == *self.tag).then(|| file.metadata().ok().map(|m| m.len()))?
    }

    fn there(&self, folder: &Path, source: &Source) -> There {
        let Some(bytes) = self.whole(&folder.join(self.file)) else { return There::No };
        // (One without a note was put there by hand, as before there were notes.)
        let Ok(note) = std::fs::read_to_string(self.note(folder)) else { return There::New };
        match note.lines().next().unwrap_or_default().trim().strip_prefix(&*self.from(source, bytes)) {
            Some(by) if by.is_empty() || by.starts_with(' ') => {
                if source.by.is_empty() || by.trim() == source.by { There::New } else { There::Older }
            }
            _ => There::No,
        }
    }
}

/// The steps to be made: their files are missing, or made from another version of the game or by another maker.
pub(super) fn missing<'a>(folder: &Path, source: &Source, steps: &'a [Step]) -> Vec<&'a Step> {
    steps.iter().filter(|step| step.there(folder, source) != There::New).collect()
}

/// Whether the native program can run with the files as they are.
pub(super) fn will_do(folder: &Path, source: &Source, steps: &[Step]) -> bool {
    steps.iter().all(|step| step.there(folder, source) != There::No)
}

fn size(folder: &Path) -> u64 {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    entries.map(|e| if e.path().is_dir() { size(&e.path()) } else { e.metadata().map_or(0, |m| m.len()) }).sum()
}

/// Whether they can be made here: this program knows how, and the disk has room for them.
pub(super) fn can(folder: &Path, source: &Source, steps: &[&Step]) -> Result<()> {
    if let Some(step) = steps.iter().find(|step| step.make.is_none()) {
        bail!("native\\{} is missing, and this boba.exe cannot make it from the game's files yet", step.file);
    }
    let needs = steps.iter().map(|step| step.room.saturating_sub(size(&step.work(folder, source)))).sum::<u64>();
    super::room_for(folder, needs, "its files")
}

/// Makes every file that is missing, and prints how far that is for the window.
pub(super) fn all(game: &Path, folder: &Path, source: &Source, steps: &[Step]) -> Result<()> {
    let missing = missing(folder, source, steps);
    can(folder, source, &missing)?;
    forget_others(folder, source, steps);
    for (n, step) in missing.iter().enumerate() {
        let said = Cell::new(None::<Instant>);
        let tell = |done: u64, total: u64| {
            if done >= total || said.get().is_none_or(|then| then.elapsed() >= Duration::from_millis(200)) {
                said.set(Some(Instant::now()));
                println!("{}", step_line(n + 1, missing.len(), step.label, (done, total), None));
            }
        };
        tell(0, 0);
        one(game, folder, source, step, &tell).with_context(|| step.file)?;
    }
    println!("{STEPS_DONE}");
    Ok(())
}

fn one(game: &Path, folder: &Path, source: &Source, step: &Step, tell: &dyn Fn(u64, u64)) -> Result<()> {
    let make = step.make.context("nobody makes it")?;
    let (work, to) = (step.work(folder, source), folder.join(step.file));
    let out = folder.join(format!("{}.part", step.file));
    std::fs::create_dir_all(&work).with_context(|| format!("making {}", work.display()))?;
    let note = std::fs::read_to_string(step.note(folder)).unwrap_or_default();
    let before = (step.there(folder, source) == There::Older).then(|| (&*to, note.split_once('\n').map_or("", |n| n.1)));
    let told = make(&Task { game, card: source.build.split_once(' ').map_or("", |b| b.1), made: folder, work: &work, out: &out, before, tell })?;
    let bytes = step.whole(&out).context("what was made is not such a file")?;
    // (On the disk before it has its name; and the old note goes first: a file without one counts as whole, which it is.)
    std::fs::File::options().write(true).open(&out)?.sync_all()?;
    match std::fs::remove_file(step.note(folder)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e).context("the note of the file before"),
        _ => {}
    }
    std::fs::rename(&out, &to).with_context(|| format!("writing {}", to.display()))?;
    super::put(&step.note(folder), format!("{} {}\n{told}", step.from(source, bytes), source.by).trim_end().as_bytes())?;
    let _ = std::fs::remove_dir_all(&work);
    let _ = std::fs::remove_dir(folder.join("making"));
    Ok(())
}

/// What was begun for another version of the game, of a step or of the maker is of no use any more.
fn forget_others(folder: &Path, source: &Source, steps: &[Step]) {
    let ours: Vec<_> = steps.iter().map(|step| step.work(folder, source)).collect();
    for other in std::fs::read_dir(folder.join("making")).into_iter().flatten().flatten().map(|e| e.path()).filter(|path| !ours.contains(path)) {
        let _ = std::fs::remove_dir_all(other);
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::Scratch;
    use super::*;

    const GAME: &Source = &Source { build: "0123456789abcdef0123 nvidia-32", by: "aa" };
    const OTHER: &Source = &Source { build: "fedcba98765432100123 nvidia-32", by: "aa" };

    /// A stand-in: "converts" the game's file in four pieces, keeps each, and stops behind the second where the game's folder says so.
    fn stand_in(task: &Task) -> Result<String> {
        let game = std::fs::read(task.game)?;
        for (n, piece) in game.chunks(game.len().div_ceil(4)).enumerate() {
            let kept = task.work.join(format!("{n}"));
            if !kept.is_file() {
                if n == 2 && task.game.with_file_name("stop").is_file() {
                    bail!("stopped");
                }
                std::fs::write(kept, piece)?;
                std::fs::write(task.work.join("made-now"), format!("{n}"))?;
            }
            (task.tell)(n as u64 + 1, 4);
        }
        let mut out = b"HUSTLER2".to_vec();
        (0..4).try_for_each(|n| std::fs::read(task.work.join(format!("{n}"))).map(|piece| out.extend(piece)))?;
        std::fs::write(task.out, out)?;
        Ok(format!("one\n{}", task.before.map_or("none".into(), |(file, told)| format!("before {} {}", file.is_file(), told.replace('\n', "/")))))
    }

    fn step(make: fn(&Task) -> Result<String>) -> Step {
        Step { file: "render.pack", tag: b"HUSTLER2", version: 1, label: PROGRAMS, room: 1 << 10, make: Some(make) }
    }

    #[test]
    fn a_stopped_start_goes_on_and_the_file_appears_only_whole() {
        let at = Scratch::new("making");
        let (game, folder, steps) = (at.0.join("game.exe"), at.0.join("native"), [step(stand_in)]);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(&game, b"the game's own bytes").unwrap();
        std::fs::write(at.0.join("stop"), b"").unwrap();
        assert!(all(&game, &folder, GAME, &steps).is_err());
        let work = steps[0].work(&folder, GAME);
        assert!(!folder.join("render.pack").exists() && work.join("1").is_file() && !work.join("2").exists());
        std::fs::remove_file(at.0.join("stop")).unwrap();
        // (The first two pieces are not made again: changed, they come through.)
        std::fs::write(work.join("0"), b"KEPT.").unwrap();
        all(&game, &folder, GAME, &steps).unwrap();
        assert_eq!(std::fs::read(folder.join("render.pack")).unwrap(), b"HUSTLER2KEPT.ame's own bytes");
        assert!(missing(&folder, GAME, &steps).is_empty());
        assert!(!folder.join("making").exists() && !folder.join("render.pack.part").exists());
        assert_eq!(std::fs::read(&game).unwrap(), b"the game's own bytes");
    }

    #[test]
    fn a_file_of_another_game_or_step_is_made_again() {
        let at = Scratch::new("versions");
        let (game, folder) = (at.0.join("game.exe"), at.0.join("native"));
        std::fs::create_dir_all(folder.join("making/old")).unwrap();
        std::fs::write(&game, b"12345678").unwrap();
        let steps = [step(stand_in)];
        assert_eq!(missing(&folder, GAME, &steps).len(), 1);
        all(&game, &folder, GAME, &steps).unwrap();
        assert!(!folder.join("making").exists());
        // Darner f45d664 (GPL-3.0-or-later). DXR and non-DXR packs are never interchangeable, even on the same vendor.
        let without = Source { build: "0123456789abcdef0123 nvidia-32+without-rays", ..*GAME };
        assert!(!will_do(&folder, &without, &steps));
        all(&game, &folder, &without, &steps).unwrap();
        assert!(will_do(&folder, &without, &steps) && !will_do(&folder, GAME, &steps));
        all(&game, &folder, GAME, &steps).unwrap();
        assert_eq!(missing(&folder, OTHER, &steps).len(), 1);
        assert_eq!(missing(&folder, GAME, &[Step { version: 2, ..step(stand_in) }]).len(), 1);
        all(&game, &folder, OTHER, &steps).unwrap();
        assert!(missing(&folder, OTHER, &steps).is_empty());
        // Cut short, or put there by hand.
        std::fs::write(folder.join("render.pack"), b"HUSTLER2").unwrap();
        assert_eq!(missing(&folder, OTHER, &steps).len(), 1);
        std::fs::remove_file(folder.join("render.pack.from")).unwrap();
        assert!(missing(&folder, OTHER, &steps).is_empty());
        std::fs::write(folder.join("render.pack"), b"something else").unwrap();
        assert_eq!(missing(&folder, OTHER, &steps).len(), 1);
    }

    #[test]
    fn a_file_of_another_maker_runs_and_is_made_again() {
        let at = Scratch::new("maker");
        let (game, folder, steps) = (at.0.join("game.exe"), at.0.join("native"), [step(stand_in)]);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(&game, b"12345678").unwrap();
        assert!(!will_do(&folder, GAME, &steps));
        all(&game, &folder, GAME, &steps).unwrap();
        let newer = &Source { by: "bb", ..*GAME };
        assert!(missing(&folder, GAME, &steps).is_empty() && will_do(&folder, GAME, &steps));
        assert!(missing(&folder, newer, &steps).len() == 1 && will_do(&folder, newer, &steps));
        // (Nobody knows the maker: then it is as good as any.)
        assert!(missing(&folder, &Source { by: "", ..*GAME }, &steps).is_empty());
        // What the one before has begun is not mixed with this one's.
        std::fs::write(at.0.join("stop"), b"").unwrap();
        assert!(all(&game, &folder, newer, &steps).is_err());
        let last = &Source { by: "cc", ..*GAME };
        assert!(all(&game, &folder, last, &steps).is_err());
        assert!(!steps[0].work(&folder, newer).exists() && steps[0].work(&folder, last).join("1").is_file());
        // The older one stays until the new one is whole.
        assert!(will_do(&folder, last, &steps));
        std::fs::remove_file(at.0.join("stop")).unwrap();
        all(&game, &folder, last, &steps).unwrap();
        assert!(missing(&folder, last, &steps).is_empty() && !folder.join("making").exists());
        // Each maker hears what the one before it left.
        let note = std::fs::read_to_string(folder.join("render.pack.from")).unwrap();
        assert_eq!(note.lines().skip(1).collect::<Vec<_>>(), ["one", "before true one/none"]);
        // A note from before makers were in it; another version of the step or a file of another length cannot be used at all.
        std::fs::write(folder.join("render.pack.from"), format!("{} 1 16", GAME.build)).unwrap();
        assert!(missing(&folder, GAME, &steps).len() == 1 && will_do(&folder, GAME, &steps));
        assert!(!will_do(&folder, GAME, &[Step { version: 2, ..step(stand_in) }]));
        std::fs::write(folder.join("render.pack.from"), format!("{} 1 161 aa", GAME.build)).unwrap();
        assert!(!will_do(&folder, GAME, &steps));
    }

    #[test]
    fn what_is_no_such_file_never_gets_the_name() {
        let at = Scratch::new("wrong");
        std::fs::write(at.0.join("game.exe"), b"x").unwrap();
        let steps = [step(|task| Ok(std::fs::write(task.out, b"half").map(|()| String::new())?))];
        assert!(all(&at.0.join("game.exe"), &at.0, GAME, &steps).is_err());
        assert!(!at.0.join("render.pack").exists());
    }

    #[test]
    fn the_list_comes_from_earlier_runs_and_again_when_they_have_grown() {
        let at = Scratch::new("list");
        let (own, game) = (at.0.join("created.bin"), at.0.join("game.exe"));
        // One compute program each, and nothing else.
        let write = |many: u64| {
            let records = (0..many).flat_map(|hash| [&[11, 0, 0, 0, 1, 5][..], &hash.to_le_bytes(), &[0]].concat());
            std::fs::write(&own, b"VICPSOS1".iter().copied().chain(records).collect::<Vec<u8>>()).unwrap();
        };
        let list = || list(&at.0, &game, std::slice::from_ref(&own), None);
        assert!(list().unwrap().is_none() && !at.0.join(LIST).exists());
        write(2);
        assert!(list().unwrap().unwrap().starts_with("2 pipelines"));
        write(3);
        assert!(list().unwrap().is_none());
        write(50_000);
        assert!(list().unwrap().unwrap().starts_with("50000 pipelines"));
        // One put there by hand stays, and none at all is nothing the start ends on.
        std::fs::remove_file(at.0.join(format!("{LIST}.from"))).unwrap();
        write(200_000);
        assert!(list().unwrap().is_none());
        assert!(STEPS.iter().all(|step| step.file != LIST));
    }

    #[test]
    fn the_list_this_program_carries_is_there_at_the_first_start() {
        let at = Scratch::new("given");
        let (own, game) = (at.0.join("created.bin"), at.0.join("game.exe"));
        let of = |hashes: std::ops::Range<u64>| {
            let records = hashes.flat_map(|hash| [&[11, 0, 0, 0, 1, 5][..], &hash.to_le_bytes(), &[0]].concat());
            b"VICPSOS1".iter().copied().chain(records).collect::<Vec<u8>>()
        };
        let [one, two] = [of(0..5), of(0..7)].map(|list| super::super::parts::tests::part("render.pipelines", &list));
        let list = |given| list(&at.0, &game, std::slice::from_ref(&own), Some(given)).unwrap();
        assert!(list(&one).unwrap().starts_with("5 pipelines") && list(&one).is_none());
        // What a run met besides is joined with it, once that is worth it or the next program carries another list.
        std::fs::write(&own, of(6..9)).unwrap();
        assert!(list(&one).is_none());
        assert!(list(&two).unwrap().starts_with("9 pipelines") && list(&two).is_none());
        // A list of a run's that is none costs nobody the one that is carried.
        std::fs::write(&own, b"something else").unwrap();
        assert!(list(&one).unwrap().starts_with("5 pipelines"));
        // The note of a start before there was one to carry: a number alone.
        std::fs::write(at.0.join(format!("{LIST}.from")), "14").unwrap();
        assert!(list(&one).unwrap().starts_with("5 pipelines"));
    }

    #[test]
    fn room_and_makers_are_looked_at_first() {
        let at = Scratch::new("room");
        let much = Step { room: 1 << 60, ..step(stand_in) };
        assert!(can(&at.0, GAME, &[&much]).unwrap_err().to_string().contains(" free on the disk of "));
        can(&at.0, GAME, &[&step(stand_in)]).unwrap();
        let nobody = Step { make: None, ..step(stand_in) };
        assert!(can(&at.0, GAME, &[&nobody]).unwrap_err().to_string().contains("cannot make it"));
    }
}
