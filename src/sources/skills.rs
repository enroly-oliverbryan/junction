//! The skills Junction ships (`skills/junction-*`), compiled in and written to OpenCode's skills
//! folder (`~/.config/opencode/skills/<name>/SKILL.md`), which the service watches. Each is
//! named `junction-*` so a skill of the user's own by the plain name works beside it. Written
//! when the worker starts and before a ticket's session sends `@junction-ticket` (`install`).
//! Junction never writes over a file there except a copy an older Junction wrote, word for word
//! (`Skill::past`), so a copy the user edited stays as it is.

use std::path::{Path, PathBuf};

/// A skill Junction ships.
pub struct Skill {
    /// Its folder in OpenCode's skills folder, and the `name` in its front matter.
    pub name: &'static str,
    pub text: &'static str,
    /// Every version an older Junction shipped. Add the shipped one to
    /// `skills/<name>/past/` and here before changing `skills/<name>/SKILL.md`.
    pub past: &'static [&'static str],
}

/// What a ticket's first prompt (`@junction-ticket <url>`) runs.
pub const TICKET: &str = "junction-ticket";

pub const SKILLS: &[Skill] = &[
    Skill { name: TICKET, text: include_str!("../../skills/junction-ticket/SKILL.md"), past: &[] },
    Skill { name: "junction-catch-up", text: include_str!("../../skills/junction-catch-up/SKILL.md"), past: &[] },
    Skill { name: "junction-decisions", text: include_str!("../../skills/junction-decisions/SKILL.md"), past: &[] },
    Skill { name: "junction-first-principles", text: include_str!("../../skills/junction-first-principles/SKILL.md"), past: &[] },
    Skill { name: "junction-pr-brief", text: include_str!("../../skills/junction-pr-brief/SKILL.md"), past: &[] },
    Skill { name: "junction-simplify", text: include_str!("../../skills/junction-simplify/SKILL.md"), past: &[] },
    Skill { name: "junction-swarm", text: include_str!("../../skills/junction-swarm/SKILL.md"), past: &[] },
];

/// The ticket skill as older Junctions shipped it, named `ticket`: a copy one wrote, word for
/// word, is removed (`remove_legacy`), leaving the name to the user's own.
pub const LEGACY_TICKET: &str = "ticket";
const LEGACY_TICKETS: &[&str] = &[include_str!("../../skills/junction-ticket/legacy/1.md"), include_str!("../../skills/junction-ticket/legacy/2.md")];

/// Writes every bundled skill to OpenCode's skills folder. Blocking, quick: a few small files.
pub fn install() {
    let dir = folder();
    remove_legacy(&dir.join(LEGACY_TICKET), LEGACY_TICKETS);
    for skill in SKILLS {
        write(&dir, skill);
    }
}

/// The path `skill` is written to in OpenCode's skills folder.
pub fn path(name: &str) -> PathBuf {
    folder().join(name).join("SKILL.md")
}

/// Writes `skill` under `dir` when it's missing, or brings it up to date when it's a version an
/// older Junction wrote. One the user edited stays.
fn write(dir: &Path, skill: &Skill) {
    let path = dir.join(skill.name).join("SKILL.md");
    let written = match std::fs::read_to_string(&path) {
        Ok(text) if text == skill.text || !skill.past.contains(&text.as_str()) => return,
        Ok(_) => std::fs::write(&path, skill.text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&path, skill.text))
        }
        Err(e) => Err(e),
    };
    if let Err(e) = written {
        crate::log::error(format_args!("writing the {} skill at {}: {e}", skill.name, path.display()));
    }
}

/// Removes the skill folder `dir` when its `SKILL.md` is one of `legacy`, word for word, and
/// nothing else is in it; only the `SKILL.md` when something else is. One the user wrote or
/// edited stays.
fn remove_legacy(dir: &Path, legacy: &[&str]) {
    let path = dir.join("SKILL.md");
    let Ok(text) = std::fs::read_to_string(&path) else { return };
    if !legacy.contains(&text.as_str()) {
        return;
    }
    let alone = std::fs::read_dir(dir).map(|entries| entries.count() == 1).unwrap_or(false);
    let removed = if alone { std::fs::remove_dir_all(dir) } else { std::fs::remove_file(&path) };
    if let Err(e) = removed {
        crate::log::error(format_args!("removing the old skill at {}: {e}", path.display()));
    }
}

/// OpenCode's skills folder: `XDG_CONFIG_HOME/opencode/skills`, else `~/.config/opencode/skills`.
fn folder() -> PathBuf {
    let base = match std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        Some(dir) => dir.into(),
        None => std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default().join(".config"),
    };
    base.join("opencode").join("skills")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("junction-skills-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn every_skill_is_named_for_its_folder_and_apart_from_the_users_own() {
        for skill in SKILLS {
            assert!(skill.name.starts_with("junction-"), "{}", skill.name);
            assert!(skill.text.starts_with(&format!("---\nname: {}\ndescription: ", skill.name)), "{}", skill.name);
            assert!(!skill.past.contains(&skill.text), "{}: a changed skill is a new one", skill.name);
        }
        let ticket = SKILLS.iter().find(|s| s.name == TICKET).expect("the ticket skill ships");
        assert!(ticket.text.contains("session_context"), "it reads the ticket through Junction");
        for legacy in LEGACY_TICKETS {
            assert!(legacy.starts_with(&format!("---\nname: {LEGACY_TICKET}\n")), "{legacy}");
        }
    }

    #[test]
    fn the_skills_name_each_other_by_their_bundled_names() {
        let names: Vec<&str> = SKILLS.iter().map(|s| s.name).collect();
        for skill in SKILLS {
            for plain in names.iter().map(|n| n.trim_start_matches("junction-")) {
                assert!(!skill.text.contains(&format!("`{plain}`")), "{} names `{plain}`, not `junction-{plain}`", skill.name);
            }
        }
    }

    #[test]
    fn a_missing_skill_is_written_an_old_one_updated_and_an_edited_one_kept() {
        let dir = temp("write");
        const PAST: &str = "---\nname: junction-x\n---\n\nAn older one.\n";
        let (past, skill) = (PAST, Skill { name: "junction-x", text: "---\nname: junction-x\n---\n\nNow.\n", past: &[PAST] });
        let path = dir.join("junction-x/SKILL.md");
        write(&dir, &skill);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), skill.text, "a missing one is written");
        std::fs::write(&path, past).unwrap();
        write(&dir, &skill);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), skill.text, "an older Junction's is brought up to date");
        let mine = format!("{past}\nMy own step.\n");
        std::fs::write(&path, &mine).unwrap();
        write(&dir, &skill);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), mine, "an edited one stays");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_ticket_skill_an_older_junction_wrote_is_removed() {
        let root = temp("legacy");
        let (old, extra, mine) = (root.join("old"), root.join("extra"), root.join("mine"));
        for d in [&old, &extra, &mine] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(old.join("SKILL.md"), LEGACY_TICKETS[1]).unwrap();
        std::fs::write(extra.join("SKILL.md"), LEGACY_TICKETS[0]).unwrap();
        std::fs::write(extra.join("notes.md"), "mine").unwrap();
        std::fs::write(mine.join("SKILL.md"), format!("{}\nMy own step.\n", LEGACY_TICKETS[1])).unwrap();
        for d in [&old, &extra, &mine, &root.join("missing")] {
            remove_legacy(d, LEGACY_TICKETS);
        }
        assert!(!old.exists(), "Junction's copy goes with its folder");
        assert!(!extra.join("SKILL.md").exists() && extra.join("notes.md").exists(), "the user's files stay");
        assert!(std::fs::read_to_string(mine.join("SKILL.md")).unwrap().ends_with("My own step.\n"), "an edited one stays");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
