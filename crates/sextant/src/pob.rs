//! The player's Path of Building, run without its window (see `sextant_pob`): which install to
//! use, and the `sextant pob` commands for trying it from a terminal.

use std::path::{Path, PathBuf};

use sextant_core::Game;
use sextant_pob::{Comparison, Install, Pob, StatChange, WorkerCommand, locate, stats::Unit};

use crate::config::Config;

/// The install to use for `game`: the configured folder when it holds the right PoB, otherwise
/// the newest one found.
pub fn install(cfg: &Config, game: Game) -> Option<Install> {
    locate::find(game, cfg.builds.pob_dir(game)).into_iter().next()
}

/// A Path of Building for `game`, not started yet: it starts with the first build loaded.
#[allow(dead_code, reason = "for the Inspect panel's item comparison")]
pub fn open(cfg: &Config, game: Game) -> Option<Pob> {
    let install = install(cfg, game)?;
    let command = WorkerCommand::current_exe().ok()?;
    // PoB's own user folder (settings, saved builds) is pointed at a folder that doesn't exist,
    // so it starts with its defaults and has nowhere to save anything.
    Some(Pob::new(install, command).with_user_dir(Config::cache_dir().join("pob-user-unused")))
}

const HELP: &str = "\
Usage:
  sextant pob find [1|2]
      list the Path of Building installs Sextant can use
  sextant pob check <build> <item> [--slot <slot>] [--game 1|2] [--pob <folder>]
      compare an item with a build's gear in Path of Building, without its window.
      <build> is a PoB XML file or a PoB code; <item> a file with item text copied in game,
      or - for standard input. --slot compares one of PoB's slots, such as \"Ring 1\".
";

/// `sextant pob …`
pub fn cli(args: &[String]) -> i32 {
    match args.first().map(String::as_str) {
        Some("find") => find(args.get(1).map(String::as_str)),
        Some("check") => match check(&args[1..]) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("sextant pob: {e}");
                1
            }
        },
        _ => {
            eprint!("{HELP}");
            2
        }
    }
}

fn game_arg(s: &str) -> Option<Game> {
    match s {
        "1" | "poe1" => Some(Game::Poe1),
        "2" | "poe2" => Some(Game::Poe2),
        _ => None,
    }
}

fn find(game: Option<&str>) -> i32 {
    let (cfg, _) = Config::load();
    let games = match game.map(game_arg) {
        None => Game::ALL.to_vec(),
        Some(Some(g)) => vec![g],
        Some(None) => {
            eprint!("{HELP}");
            return 2;
        }
    };
    for g in games {
        let name = if g == Game::Poe1 { "Path of Exile 1" } else { "Path of Exile 2" };
        let found = locate::find(g, cfg.builds.pob_dir(g));
        if let Some(dir) = cfg.builds.pob_dir(g)
            && let Err(e) = locate::inspect(dir, g)
        {
            println!("{name}: the folder in settings, {}, is not used: {e}", dir.display());
        }
        if found.is_empty() {
            println!("{name}: no Path of Building found");
        }
        for (i, f) in found.iter().enumerate() {
            println!("{name}: {} {} ({:?}){}", f.version, f.root.display(), f.kind, if i == 0 { " ← used" } else { "" });
        }
    }
    0
}

fn read_arg(arg: &str) -> Result<String, String> {
    if arg == "-" {
        let mut s = String::new();
        std::io::Read::read_to_string(&mut std::io::stdin(), &mut s).map_err(|e| format!("standard input: {e}"))?;
        return Ok(s);
    }
    std::fs::read_to_string(arg).map_err(|e| format!("{arg}: {e}"))
}

fn check(args: &[String]) -> Result<(), String> {
    let mut positional = Vec::new();
    let (mut slot, mut game, mut folder) = (None, None, None::<PathBuf>);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = || it.next().ok_or_else(|| format!("{a} needs a value"));
        match a.as_str() {
            "--slot" => slot = Some(value()?.clone()),
            "--game" => game = Some(game_arg(value()?).ok_or("--game is 1 or 2")?),
            "--pob" => folder = Some(crate::os::expand_home(value()?)),
            _ => positional.push(a.as_str()),
        }
    }
    let [build_arg, item_arg] = positional[..] else { return Err(format!("needs a build and an item\n\n{HELP}")) };
    // A file, or else the argument is a PoB code.
    let build = if Path::new(build_arg).is_file() { read_arg(build_arg)? } else { build_arg.to_owned() };
    let item = read_arg(item_arg)?;
    let game = match game {
        Some(g) => g,
        None => {
            let parsed = if build.trim_start().starts_with('<') { sextant_core::build::parse_pob_xml(&build) } else { sextant_core::build::parse_pob_code(build.trim()) };
            parsed.map_err(|e| format!("the build can't be read: {e}"))?.game
        }
    };
    let (cfg, _) = Config::load();
    let install = match &folder {
        Some(dir) => locate::inspect(dir, game).map_err(|e| format!("{}: {e}", dir.display()))?,
        None => install(&cfg, game).ok_or("no Path of Building found for this game; set its folder with --pob or in Settings")?,
    };
    eprintln!("Path of Building {} in {}", install.version, install.root.display());
    let command = WorkerCommand::current_exe().map_err(|e| e.to_string())?;
    let mut pob = Pob::new(install, command).with_user_dir(Config::cache_dir().join("pob-user-unused"));
    let base = pob.load_build(&build).map_err(|e| e.to_string())?;
    println!(
        "{} {}, main skill {}",
        base.level.map(|l| format!("Level {l}")).unwrap_or_default(),
        base.ascendancy.as_deref().or(base.class.as_deref()).unwrap_or("character"),
        base.main_skill.as_deref().unwrap_or("none"),
    );
    let cmp = pob.compare(&item, slot.as_deref()).map_err(|e| e.to_string())?;
    print!("{}", report(&cmp));
    Ok(())
}

fn number(unit: Unit, v: f64) -> String {
    match unit {
        Unit::Dps if v.abs() >= 1000.0 => thousands(v.round()),
        Unit::Dps | Unit::PerSecond => format!("{v:.1}"),
        Unit::Percent => format!("{v:.0}%"),
        Unit::Multiplier => format!("{:+.1}%", (v - 1.0) * 100.0),
        Unit::Count => thousands(v.round()),
    }
}

fn thousands(v: f64) -> String {
    let s = format!("{:.0}", v.abs());
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if v < 0.0 { format!("-{out}") } else { out }
}

fn change_line(c: &StatChange) -> String {
    let pct = c.percent().filter(|_| matches!(c.unit, Unit::Dps | Unit::Count)).map(|p| format!("  ({p:+.1}%)")).unwrap_or_default();
    let line = format!("  {} {:<22} {:>14} → {:<14}{pct}", if c.better() { '+' } else { '-' }, c.label, number(c.unit, c.before), number(c.unit, c.after));
    format!("{}\n", line.trim_end())
}

/// The comparison as text, one block per slot.
pub fn report(cmp: &Comparison) -> String {
    let mut out = String::new();
    if cmp.slots.is_empty() {
        out.push_str(&format!("{} fits no slot Path of Building compares (flasks, gems and the like).\n", cmp.item));
    }
    for (slot, changes) in cmp.changes() {
        out.push_str(&format!("\n{} in {}{}:\n", cmp.item, slot.label, slot.replaces.as_ref().map(|r| format!(", replacing {r}")).unwrap_or_else(|| " (empty)".into())));
        if changes.is_empty() {
            out.push_str("  no change\n");
        }
        for c in &changes {
            out.push_str(&change_line(c));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use sextant_pob::{SlotComparison, Stats};

    #[test]
    fn report_lists_each_slot_and_change() {
        let before = Stats { combined_dps: Some(1_234_567.0), life: Some(4961.0), cold_res: Some(75.0), movement_speed: Some(1.2), ..Stats::default() };
        let after = Stats { combined_dps: Some(1_300_000.0), life: Some(4776.0), cold_res: Some(75.0), movement_speed: Some(1.3), ..Stats::default() };
        let cmp = Comparison {
            item: "Brood Circle, Ruby Ring".into(),
            before: before.clone(),
            slots: vec![
                SlotComparison { slot: "Ring 2".into(), label: "Ring 2".into(), replaces: Some("Blight Whorl, Steel Ring".into()), after },
                SlotComparison { slot: "Ring 1".into(), label: "Ring 1".into(), replaces: None, after: before },
            ],
        };
        let text = report(&cmp);
        assert!(text.contains("Brood Circle, Ruby Ring in Ring 2, replacing Blight Whorl, Steel Ring:"), "{text}");
        assert!(text.contains("  + Combined DPS                1,234,567 → 1,300,000       (+5.3%)\n"), "{text}");
        assert!(text.contains("  - Life                            4,961 → 4,776           (-3.7%)\n"), "{text}");
        assert!(text.contains("  + Movement speed                 +20.0% → +30.0%\n"), "{text}");
        assert!(text.contains("in Ring 1 (empty):\n  no change"), "{text}");
        assert!(!text.contains("Cold"));
    }
}
