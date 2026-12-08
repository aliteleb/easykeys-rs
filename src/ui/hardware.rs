//! Learning extra mouse buttons: the window the + next to "Extra buttons"
//! opens in a profile, and renaming or removing a learned button.

use super::{Api, Ui, spawn, with};
use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Default)]
pub struct State {
    /// 0 idle, 1 listening, 2 a button was found
    pub learn: i32,
    pub down: HashSet<String>,
    map: Value,
    /// Counts down while listening; stops listening at zero.
    timer: slint::Timer,
    left: i32,
    note: String,
    dup: String,
    /// Can its own job be turned off? See hardware::own_job.
    own: i32,
}

/// How long to wait for a press.
const LISTEN_SECONDS: i32 = 30;

pub fn wire(api: &Api) {
    api.on_hw_learn_open(|| with(open_learn));
    api.on_hw_learn_start(|| with(learn_start));
    api.on_hw_learn_stop(|| with(learn_stop));
    api.on_hw_save_map(|| with(save_map));
    api.on_hw_learn_again(|| {
        with(|u| {
            spawn(|| crate::api::handle("hwLearnAgain", &Value::Null), |_, _| {});
            begin_listening(u);
        })
    });
    api.on_hw_rename(|old, new| {
        let (old, new) = (old.to_string(), new.to_string());
        with(move |u| {
            u.st().set_hw_renaming("".into());
            if old != new.trim() && u.call("hwRenameMap", json!({ "old": old, "new": new }), &crate::i18n::tr("Button renamed")).is_some() {
                u.reload_doc();
            }
            u.render();
        })
    });
    api.on_hw_remove(|name| {
        let name = name.to_string();
        with(move |u| {
            if u.call("hwRemoveMap", json!({ "name": name }), &crate::i18n::tr("Button removed")).is_some() {
                u.reload_doc();
                u.render();
            }
        })
    });
}

fn hex4(v: &Value) -> String {
    format!("{:04X}", v.as_i64().unwrap_or(0))
}

/// The + next to "Extra buttons": the window to learn one, ready to start.
fn open_learn(u: &mut Ui) {
    if u.hw.learn != 0 {
        learn_stop(u);
    }
    u.st().set_hw_name("".into());
    u.set_modal("learn-button");
    render(u);
}

fn learn_start(u: &mut Ui) {
    u.st().set_hw_name("".into());
    // Opening the devices takes a moment: not on the window's thread.
    spawn(
        || crate::api::handle("hwLearnStart", &Value::Null),
        |u, r| {
            if let Err(e) = r {
                u.toast(&e, 2);
                stop_now(u);
            }
        },
    );
    begin_listening(u);
}

fn begin_listening(u: &mut Ui) {
    u.hw.learn = 1;
    u.hw.map = Value::Null;
    u.hw.left = LISTEN_SECONDS;
    u.hw.timer.start(slint::TimerMode::Repeated, std::time::Duration::from_secs(1), || {
        with(|u| {
            if u.hw.learn != 1 {
                u.hw.timer.stop();
                return;
            }
            u.hw.left -= 1;
            if u.hw.left <= 0 {
                learn_stop(u);
                u.toast(&crate::i18n::tr("No button was pressed. Start again when you're ready."), 0);
                return;
            }
            u.st().set_hw_learn_left(u.hw.left);
        })
    });
    u.render();
}

fn stop_now(u: &mut Ui) {
    u.hw.timer.stop();
    u.hw.learn = 0;
    u.hw.map = Value::Null;
    u.render();
}

pub fn learn_stop(u: &mut Ui) {
    if u.hw.learn == 0 {
        return;
    }
    stop_now(u);
    // Answer the click right away; the devices close in the background.
    spawn(|| crate::api::handle("hwLearnStop", &Value::Null), |_, _| {});
}

pub fn learn_event(u: &mut Ui, v: Value) {
    if u.hw.learn == 0 {
        return;
    }
    match v["state"].as_str() {
        Some("detected") => {
            u.hw.timer.stop();
            u.hw.learn = 2;
            u.hw.map = v["map"].clone();
            u.hw.note = v["note"].as_str().unwrap_or("").to_string();
            u.hw.dup = v["existing"].as_str().unwrap_or("").to_string();
            u.hw.own = v["own"].as_i64().unwrap_or(0) as i32;
            // Recommended: the button only does what it's bound to.
            u.st().set_hw_turn_off(true);
            let kind = v["kind"].as_str().unwrap_or("").to_string();
            u.hw.map["_kind"] = json!(kind);
            u.st().set_hw_name(v["name"].as_str().unwrap_or("").into());
            u.render();
        }
        _ => {}
    }
}

fn save_map(u: &mut Ui) {
    let mut map = u.hw.map.clone();
    if !map.is_object() {
        return;
    }
    if let Some(o) = map.as_object_mut() {
        o.remove("_kind");
    }
    map["KeyName"] = json!(u.st().get_hw_name().trim());
    if u.hw.own == 1 && !u.st().get_hw_turn_off() {
        map["KeepOwnJob"] = json!(true);
    }
    if u.call("hwSaveMap", json!({ "map": map }), &crate::i18n::tr("Button saved")).is_some() {
        u.hw.learn = 0;
        u.hw.map = Value::Null;
        u.reload_doc();
        u.close_modal();
        u.render();
    }
}

/// A learned button went down or up.
pub fn pressed(u: &mut Ui, name: &str, down: bool) {
    if down {
        u.hw.down.insert(name.to_string());
    } else {
        u.hw.down.remove(name);
    }
    if u.page == "profile" {
        u.render();
    }
}

/// The learning window's state.
pub fn render(u: &mut Ui) {
    let s = u.st();
    s.set_hw_learn(u.hw.learn);
    let info = if u.hw.learn == 2 {
        let m = &u.hw.map;
        format!("{} · {}:{}", m["_kind"].as_str().unwrap_or(""), hex4(&m["VID"]), hex4(&m["PID"]))
    } else {
        String::new()
    };
    s.set_hw_learn_left(u.hw.left);
    s.set_hw_learn_own(u.hw.own);
    s.set_hw_learn_note(if u.hw.learn == 2 { u.hw.note.clone() } else { String::new() }.into());
    s.set_hw_learn_dup(if u.hw.learn == 2 { u.hw.dup.clone() } else { String::new() }.into());
    s.set_hw_learn_info(info.into());
}
