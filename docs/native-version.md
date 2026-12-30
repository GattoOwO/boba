# The native version

Tequila can run the game in two ways:

- **Classic** runs the console version of the game and translates what it does while you play.
- **Native** makes a Windows program from your own copy of the game and runs that.

The launcher starts Classic unless you choose otherwise. Both use the same saves, the same
`settings.ini` and the same key bindings, so you can change back at any time.

## Choosing it

Launcher: Play page, or Settings > Game & Paths, **Experimental: Native PC renderer** (off by default).

## What you need

- The game in version 1.0.2.1. With another version, the classic one starts.
- About 7.5 GB free on the disk Tequila is on and as much on the disk of the cache folder, or
  about 11 GB if that is one disk. Most of it stays free: the made files take about 1.3 GB, the
  pipelines come on top. Later starts want about 5 GB free on Tequila's disk.
- While you play, unpacked textures are kept in the cache folder so that they load faster the next
  time, as in the classic version: up to 256 GB. It stops growing when the disk has less
  than 40 GB free. Set
  **DirectStorage Cache Cap** in the launcher to allow less, or 0 for none.

## The first start

The first native start makes its files from your game and prepares your graphics card's programs.
That can take half an hour or more and shows its progress. Later starts skip it. Some of it is done again
after a new graphics driver or a Tequila update that needs it.

If the native version cannot start, the classic one starts instead, and the launcher says so.

## Settings that differ

Rows of the launcher that the native version does not use say so once Native is chosen.
**Prepare Shaders** is for the classic version only.

## Where the files are

| What | Where |
| --- | --- |
| Tequila's own parts | `native\` beside `tequila.exe` |
| Files made from your game | the same folder: `render.pack`, `render.pipelines`, `tequila.exe` |
| Prepared pipelines | `pipelines\pc` in the cache folder |
| Logs | `logs\tequila-native.log` in the launcher's folder (Console > Open Logs Folder) |

The made files come from your copy of the game. Do not share them.

To get the room back: PC Setup > Native version > **Delete made files**. Saves and settings stay.
The next native start makes the files again. Uninstalling Tequila with its uninstaller deletes the
files in `native\` too; the cache folder stays, as it does for the classic version.

## If something goes wrong

1. Choose Classic and check whether the problem is there as well.
2. Launcher: Console > **Copy Support Bundle**. It has the native logs and the list of what could not be
   made (`render.pack.missing.txt`), never the game's data.
