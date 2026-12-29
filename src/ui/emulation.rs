//! The emulators window on the Games page: folders of console games, each
//! with its console and the emulator that plays it, and the emulators found.

use super::{Api, EmFolder, Ui, spawn, with};
use crate::i18n::tr;
use crate::library::{self, Source, emu};
use crate::trf;
use slint::SharedString;
use std::path::Path;

#[derive(Default)]
pub struct State {
    /// The emulators on this PC (found once a session, in the background).
    found: Option<Vec<emu::Found>>,
    looking: bool,
    /// The folder being set up.
    edit: Option<emu::Folder>,
    /// The emulators offered for its console.
    choices: Vec<emu::Found>,
    /// Its games for that console (none while counting).
    count: Option<usize>,
    counting: u64,
}

pub fn wire(api: &Api) {
    api.on_emu_open(|| with(open));
    api.on_emu_add(|| with(pick_dir));
    api.on_emu_remove(|i| with(move |u| remove(u, i.max(0) as usize)));
    api.on_emu_platform(|i| with(move |u| set_platform(u, i.max(0) as usize)));
    api.on_emu_emulator(|i| with(move |u| set_emulator(u, i.max(0) as usize)));
    api.on_emu_exe(|| with(pick_exe));
    api.on_emu_save(|| with(save));
    api.on_emu_back(|| {
        with(|u| {
            u.em.edit = None;
            render(u);
        })
    });
}

pub fn open(u: &mut Ui) {
    u.em.edit = None;
    u.set_modal("emulators");
    look(u);
    render(u);
}

/// A folder of console games found on a disk: set up here, its console known.
pub fn set_up(u: &mut Ui, dir: String, platform: &str) {
    open(u);
    u.em.edit = Some(emu::Folder { dir, platform: platform.to_string(), ..Default::default() });
    fill_choices(u);
    count(u);
    render(u);
}

/// For screenshots: the window, or a folder being set up.
pub fn shot(u: &mut Ui, dir: &str) {
    open(u);
    if !dir.is_empty() {
        let platform = emu::guess_platform(dir).unwrap_or("").to_string();
        u.em.edit = Some(emu::Folder { dir: dir.to_string(), platform, ..Default::default() });
        fill_choices(u);
        count(u);
        render(u);
    }
}

/// Looks for the emulators on this PC (once).
fn look(u: &mut Ui) {
    if u.em.found.is_some() || u.em.looking {
        return;
    }
    u.em.looking = true;
    spawn(emu::find_emulators, |u, found| {
        u.em.looking = false;
        u.em.found = Some(found);
        if u.em.edit.is_some() {
            fill_choices(u);
        }
        render(u);
    });
}

fn emulator_name(f: &emu::Found) -> String {
    match emu::emulator(f.id) {
        Some(e) => e.name.to_string(),
        None => Path::new(&f.exe).file_stem().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
    }
}

fn folder_name(dir: &str) -> String {
    Path::new(dir).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| dir.to_string())
}

fn render(u: &mut Ui) {
    let s = u.st();
    s.set_em_looking(u.em.looking);
    let set = emu::settings();
    let games = library::games();
    let rows: Vec<EmFolder> = set
        .folders
        .iter()
        .map(|f| {
            let platform = emu::platform(&f.platform).map(|p| p.name).unwrap_or("");
            let emulator = match emu::emulator(&f.emulator) {
                Some(e) => e.name.to_string(),
                None => folder_name(&f.exe),
            };
            let prefix = format!("{}\\", f.dir.trim_end_matches('\\').to_lowercase());
            let n = games.iter().filter(|g| g.source == Source::Emulated && g.rom.to_lowercase().starts_with(&prefix)).count();
            EmFolder {
                title: format!("{platform} · {}", folder_name(&f.dir)).into(),
                sub: trf!("{} · Games: {}", emulator, n).into(),
            }
        })
        .collect();
    s.set_em_folders(super::model(rows));
    let mut names: Vec<String> = Vec::new();
    for f in u.em.found.iter().flatten() {
        let n = emulator_name(f);
        if !names.contains(&n) {
            names.push(n);
        }
    }
    s.set_em_found(super::model(if names.is_empty() { Vec::new() } else { vec![SharedString::from(names.join(" · "))] }));

    s.set_em_edit(u.em.edit.is_some());
    let Some(f) = &u.em.edit else { return };
    let platform = emu::PLATFORMS.iter().position(|p| p.id == f.platform);
    s.set_ed_dir(folder_name(&f.dir).into());
    s.set_ed_platforms(super::model(emu::PLATFORMS.iter().map(|p| SharedString::from(p.name)).collect()));
    s.set_ed_platform(platform.map(|i| i as i32).unwrap_or(-1));
    let mut labels: Vec<SharedString> = Vec::new();
    for c in &u.em.choices {
        let name = emulator_name(c);
        let twice = u.em.choices.iter().filter(|o| emulator_name(o) == name).count() > 1;
        let parent = Path::new(&c.exe).parent().map(|d| folder_name(&d.to_string_lossy())).unwrap_or_default();
        labels.push(if twice { format!("{name} · {parent}") } else { name }.into());
    }
    s.set_ed_emus(super::model(labels));
    s.set_ed_emu(u.em.choices.iter().position(|c| c.exe.eq_ignore_ascii_case(&f.exe)).map(|i| i as i32).unwrap_or(-1));
    let pl = emu::platform(&f.platform);
    let hint = match pl {
        None => tr("Choose the console first."),
        Some(p) => {
            let like = emu::EMULATORS.iter().find(|e| e.platforms.contains(&p.id)).map(|e| e.name).unwrap_or("RetroArch");
            trf!("No emulator for {} was found on this PC. Install one, like {}, or choose its file.", p.name, like)
        }
    };
    s.set_ed_hint(hint.into());
    s.set_ed_count(
        match (pl, u.em.count) {
            (None, _) => String::new(),
            (Some(_), None) => tr("Counting games…"),
            (Some(_), Some(0)) => tr("No games for this console in this folder"),
            (Some(_), Some(n)) => trf!("Games found: {}", n),
        }
        .into(),
    );
    s.set_ed_ok(!f.exe.is_empty() && u.em.count.is_some_and(|n| n > 0));
}

/// A folder to add: its console guessed from its name and files.
fn pick_dir(u: &mut Ui) {
    let _ = u;
    spawn(
        || {
            let dir = crate::sysinfo::browse_folder(&tr("Choose a folder of games"))?;
            let platform = emu::guess_platform(&dir).unwrap_or("").to_string();
            Some((dir, platform))
        },
        |u, r| {
            let Some((dir, platform)) = r else { return };
            // A folder added before: change it.
            let old = emu::settings().folders.into_iter().find(|f| f.dir.eq_ignore_ascii_case(&dir));
            let keep = u.em.edit.take();
            let mut f = old.unwrap_or_else(|| emu::Folder { dir: dir.clone(), platform, ..Default::default() });
            // Changing the folder of one being set up keeps its emulator.
            if let Some(k) = keep
                && f.exe.is_empty()
            {
                f.emulator = k.emulator;
                f.exe = k.exe;
                f.args = k.args;
                if f.platform.is_empty() {
                    f.platform = k.platform;
                }
            }
            u.em.edit = Some(f);
            u.set_modal("emulators");
            look(u);
            fill_choices(u);
            count(u);
            render(u);
        },
    );
}

/// The emulators for the folder's console; one is chosen if none is yet.
fn fill_choices(u: &mut Ui) {
    let Some(f) = &mut u.em.edit else { return };
    let mut choices: Vec<emu::Found> =
        u.em.found.iter().flatten().filter(|c| emu::emulator(c.id).is_some_and(|e| e.platforms.contains(&f.platform.as_str()))).cloned().collect();
    // One chosen by hand stays offered, whatever it is.
    if !f.exe.is_empty() && !choices.iter().any(|c| c.exe.eq_ignore_ascii_case(&f.exe)) {
        choices.insert(0, emu::Found { id: emu::identify(&f.exe).map(|e| e.id).unwrap_or(""), exe: f.exe.clone() });
    }
    let platform = f.platform.clone();
    let fits = |exe: &str| emu::identify(exe).is_none_or(|e| e.platforms.contains(&platform.as_str()));
    if (f.exe.is_empty() || !fits(&f.exe))
        && let Some(c) = choices.iter().find(|c| fits(&c.exe))
    {
        choose(f, c);
    }
    u.em.choices = choices;
    let args = u.em.edit.as_ref().map(|f| f.args.clone()).unwrap_or_default();
    u.st().set_ed_args(args.into());
}

fn choose(f: &mut emu::Folder, c: &emu::Found) {
    f.exe = c.exe.clone();
    match emu::emulator(c.id) {
        Some(e) => {
            f.emulator = e.id.to_string();
            f.args = emu::args_for(e, &c.exe, &f.platform);
        }
        None => {
            f.emulator = String::new();
            f.args = "\"{rom}\"".into();
        }
    }
}

/// Counts the folder's games for its console, in the background.
fn count(u: &mut Ui) {
    let Some(f) = &u.em.edit else { return };
    u.em.count = None;
    u.em.counting += 1;
    let job = u.em.counting;
    let (dir, platform) = (f.dir.clone(), f.platform.clone());
    spawn(
        move || emu::roms(&dir, &platform).len(),
        move |u, n| {
            if u.em.counting == job {
                u.em.count = Some(n);
                render(u);
            }
        },
    );
}

fn set_platform(u: &mut Ui, i: usize) {
    let Some(p) = emu::PLATFORMS.get(i) else { return };
    let Some(f) = &mut u.em.edit else { return };
    if f.platform == p.id {
        return;
    }
    f.platform = p.id.to_string();
    // RetroArch's core depends on the console.
    if let Some(e) = emu::emulator(&f.emulator)
        && e.platforms.contains(&p.id)
    {
        f.args = emu::args_for(e, &f.exe.clone(), p.id);
    }
    fill_choices(u);
    count(u);
    render(u);
}

fn set_emulator(u: &mut Ui, i: usize) {
    let Some(c) = u.em.choices.get(i).cloned() else { return };
    let Some(f) = &mut u.em.edit else { return };
    choose(f, &c);
    let args = f.args.clone();
    u.st().set_ed_args(args.into());
    render(u);
}

/// An emulator's exe chosen by hand (kept for next time when it's one InputForge knows).
fn pick_exe(u: &mut Ui) {
    let _ = u;
    spawn(
        || crate::sysinfo::browse_file(&tr("Programs (*.exe)"), "*.exe"),
        |u, exe| {
            let Some(exe) = exe else { return };
            let id = emu::identify(&exe).map(|e| e.id).unwrap_or("");
            if !id.is_empty() {
                let mut set = emu::settings();
                if !set.extra.iter().any(|x| x.eq_ignore_ascii_case(&exe)) {
                    set.extra.push(exe.clone());
                    let _ = emu::save(&set);
                }
                if let Some(found) = &mut u.em.found
                    && !found.iter().any(|f| f.exe.eq_ignore_ascii_case(&exe))
                {
                    found.push(emu::Found { id, exe: exe.clone() });
                }
            }
            let Some(f) = &mut u.em.edit else { return };
            choose(f, &emu::Found { id, exe });
            fill_choices(u);
            render(u);
        },
    );
}

fn save(u: &mut Ui) {
    let Some(mut f) = u.em.edit.take() else { return };
    let args = u.st().get_ed_args().trim().to_string();
    f.args = if args.is_empty() { "\"{rom}\"".into() } else { args };
    if !f.args.contains("{rom}") {
        f.args.push_str(" \"{rom}\"");
    }
    let mut set = emu::settings();
    match set.folders.iter_mut().find(|o| o.dir.eq_ignore_ascii_case(&f.dir)) {
        Some(o) => *o = f,
        None => set.folders.push(f),
    }
    if let Err(e) = emu::save(&set) {
        u.toast(&e, 2);
        return;
    }
    library::scan_in_background();
    u.st().set_gm_scanning(true);
    u.toast(&tr("Folder saved. Its games are being added to your library."), 1);
    render(u);
}

fn remove(u: &mut Ui, i: usize) {
    let set = emu::settings();
    let Some(f) = set.folders.get(i).cloned() else { return };
    let text = trf!("Take the games in {} out of your library? Their files stay where they are.", folder_name(&f.dir));
    u.ask(&text, &tr("Remove"), move |u| {
        let mut set = emu::settings();
        set.folders.retain(|o| !o.dir.eq_ignore_ascii_case(&f.dir));
        if let Err(e) = emu::save(&set) {
            u.toast(&e, 2);
        }
        library::forget_folder(&f.dir);
        open(u);
    });
}
