//! The step that makes `render.pack` ([`super::making`]): every shader container out of the player's own game files (`larp_archive`), as PC programs
//! for the card of this PC (`larp_pack`; `native/docs/MAKING_THE_PACK.md`). It needs no list of the engine's pipelines, so a first start makes the
//! whole pack (from Darner's `native/programs.rs`, GPL-3.0-or-later). A program that cannot be made is left out: the native program leaves out what is drawn with it and says so in its log.

use std::fmt::Write as _;

use anyhow::{Context, Result, anyhow, ensure};

use super::making::Task;

/// The programs that could not be made, each with its reason; beside the pack, for a report of a fault.
const MISSING: &str = "render.pack.missing.txt";

/// What of this program a pack comes from (the translator, our own programs, the crate that makes it), in a word: a pack another one made may draw a
/// little otherwise. It sets the translator for that card, in the whole process: ask in one of its own (`tequila native-by`).
pub(super) fn by(card: &str) -> Result<String> {
    let card = card.parse().map_err(|()| anyhow!("no kind of card to make programs for: `{card}`"))?;
    let mut word = String::new();
    larp_pack::identity(card)[..8].iter().for_each(|b| _ = write!(word, "{b:02x}"));
    Ok(word)
}

pub(super) fn make(task: &Task) -> Result<String> {
    let card = task.card.parse().map_err(|()| anyhow!("no kind of card to make programs for: `{}`", task.card))?;
    // (One thread is left to the window, and to whatever else the player does meanwhile.)
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).saturating_sub(1).max(1);
    let containers = larp_pack::of_game(task.game.parent().context("the game's folder")?, threads).context("reading the game's shaders")?;
    ensure!(!containers.is_empty(), "the game's files hold no shaders that can be read");
    let before = task.before.map(|(pack, recipe)| larp_pack::Before { pack, recipe });
    let went = larp_pack::make(&containers, card, task.work, task.out, threads, before, &|_| Ok(()), task.tell).map_err(|why| anyhow!(why))?;
    let made: usize = went.made.iter().sum();
    ensure!(made > 0, "none of the game's {} shaders could be converted, such as {}", containers.len(), went.missing.first().map_or("", |m| &m.why));
    let mut text = format!("{made} programs and {} halves of pairs made for {card}, {} not; {} programs were there already\n", went.joined, went.missing.len(), went.kept);
    println!("native         {}", text.trim());
    for m in &went.missing {
        let _ = writeln!(text, "{:016x} {:?}: {}", m.hash, m.stage, m.why);
    }
    // (Only told: the pack is as good without it.)
    let _ = std::fs::write(task.made.join(MISSING), text);
    Ok(larp_pack::recipe(card))
}
