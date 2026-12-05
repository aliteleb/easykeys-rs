//! The Mouse page: DPI, lighting and learned buttons.

use super::{Api, DeviceRow, MapRow, Ui, model, spawn, with};
use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Default)]
pub struct State {
    /// 0 idle, 1 listening, 2 a button was found
    pub learn: i32,
    pub down: HashSet<String>,
    /// One per DPI control shown: (vid, pid, device, values)
    devices: Vec<(i64, i64, i64, Vec<i64>)>,
    loaded: bool,
    map: Value,
    log: Vec<String>,
    dpi_seq: u64,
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
    api.on_hw_refresh(|| with(load));
    api.on_hw_dpi(|row, idx| with(move |u| set_dpi(u, row, idx)));
    api.on_hw_light(|mode| {
        with(move |u| {
            spawn(
                move || crate::api::handle("hwSetLighting", &json!({ "mode": mode })),
                |u, r| match r {
                    Ok(_) => u.toast(&crate::i18n::tr("Lighting changed"), 1),
                    Err(e) => u.toast(&e, 2),
                },
            );
            let _ = u;
        })
    });
    api.on_hw_learn_start(|| with(learn_start));
    api.on_hw_learn_stop(|| with(learn_stop));
    api.on_hw_save_map(|| with(save_map));
    api.on_hw_learn_again(|| {
        with(|u| {
            u.hw.log.clear();
            spawn(|| crate::api::handle("hwLearnAgain", &Value::Null), |_, _| {});
            begin_listening(u);
        })
    });
    api.on_hw_rename(|old, new| {
        let (old, new) = (old.to_string(), new.to_string());
        with(move |u| {
            u.st().set_hw_renaming("".into());
            if old != new.trim() && u.call("hwRenameMap", json!({ "old": old, "new": new }), &crate::i18n::tr("Button renamed")).is_some() {
                load(u);
            }
            u.render();
        })
    });
    api.on_hw_keep_own(|name| {
        let name = name.to_string();
        with(move |u| {
            if let Some(v) = u.call("hwKeepOwn", json!({ "name": name }), "") {
                let keep = v["keep"].as_bool().unwrap_or(false);
                u.toast(&if keep { crate::i18n::tr("It keeps its own job, and your binding runs too") } else { crate::i18n::tr("Its own job is off: it only does what you bind") }, 1);
                u.reload_doc();
                u.render();
            }
        })
    });
    api.on_hw_remove(|name| {
        let name = name.to_string();
        with(move |u| {
            if u.call("hwRemoveMap", json!({ "name": name }), &crate::i18n::tr("Button removed")).is_some() {
                load(u);
            }
        })
    });
}

fn hex4(v: &Value) -> String {
    format!("{:04X}", v.as_i64().unwrap_or(0))
}

/// Opening the page: find the mice and which learned buttons are held.
pub fn open(u: &mut Ui) {
    if !u.hw.loaded {
        load(u);
    }
    if let Ok(Value::Array(names)) = crate::api::handle("hwPressed", &Value::Null) {
        u.hw.down = names.iter().filter_map(|n| n.as_str().map(str::to_string)).collect();
    }
}

fn load(u: &mut Ui) {
    u.hw.loaded = true;
    u.st().set_hw_loading(true);
    spawn(
        || crate::api::handle("hwDevices", &Value::Null),
        |u, r| {
            u.st().set_hw_loading(false);
            match r {
                Ok(d) => fill_devices(u, &d),
                Err(e) => u.toast(&e, 2),
            }
            u.render();
        },
    );
}

fn fill_devices(u: &mut Ui, list: &Value) {
    let mut rows = Vec::new();
    let mut ctl = Vec::new();
    for d in list.as_array().into_iter().flatten() {
        let name = d["name"].as_str().map(str::to_string).unwrap_or_else(|| crate::i18n::tr("Mouse"));
        let sub = format!("USB ID {}:{}", hex4(&d["vid"]), hex4(&d["pid"]));
        let mapped = d["mapped"].as_i64().unwrap_or(0) as i32;
        let lighting = d["lighting"]["mode"].as_i64();
        let dpis: Vec<&Value> = d["dpi"].as_array().into_iter().flatten().collect();
        let base = DeviceRow { name: name.clone().into(), sub: sub.clone().into(), mapped, has_lighting: lighting.is_some(), lighting: lighting.unwrap_or(0) as i32, ..Default::default() };
        if dpis.is_empty() {
            rows.push(base);
            ctl.push((0, 0, 0, Vec::new()));
            continue;
        }
        let many = dpis.len() > 1;
        for (n, x) in dpis.into_iter().enumerate() {
            let values: Vec<i64> = x["values"].as_array().into_iter().flatten().filter_map(Value::as_i64).collect();
            let cur = x["current"].as_i64().and_then(|c| values.iter().position(|v| *v == c)).unwrap_or(0);
            let mut r = base.clone();
            if many {
                r.name = crate::trf!("{} · device {}", name, x["device"].as_i64().unwrap_or(0)).into();
            }
            // Lighting is shown once.
            if n > 0 {
                r.has_lighting = false;
            }
            r.has_dpi = !values.is_empty();
            r.dpi_values = model(values.iter().map(|v| *v as i32).collect());
            r.dpi_index = cur as i32;
            rows.push(r);
            ctl.push((d["vid"].as_i64().unwrap_or(0), d["pid"].as_i64().unwrap_or(0), x["device"].as_i64().unwrap_or(0), values));
        }
    }
    u.hw.devices = ctl;
    u.lists.hw_devices.set(rows);
}

/// The slider moved: apply the value once it rests for a moment.
fn set_dpi(u: &mut Ui, row: i32, idx: i32) {
    let Some((vid, pid, device, values)) = u.hw.devices.get(row.max(0) as usize).cloned() else { return };
    let Some(dpi) = values.get(idx.max(0) as usize).copied() else { return };
    u.hw.dpi_seq += 1;
    let seq = u.hw.dpi_seq;
    slint::Timer::single_shot(std::time::Duration::from_millis(350), move || {
        with(move |u| {
            if u.hw.dpi_seq != seq {
                return;
            }
            spawn(
                move || crate::api::handle("hwSetDpi", &json!({ "vid": vid, "pid": pid, "device": device, "dpi": dpi })),
                |u, r| match r {
                    Ok(v) => u.toast(&crate::trf!("DPI set to {}", v["dpi"].as_i64().unwrap_or(0)), 1),
                    Err(e) => u.toast(&e, 2),
                },
            );
        })
    });
}

fn learn_start(u: &mut Ui) {
    u.hw.log.clear();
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
    if u.page == "hardware" {
        u.render();
    }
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
        Some("raw") if u.hw.learn == 1 => {
            u.hw.log.push(v["line"].as_str().unwrap_or("").to_string());
            if u.hw.log.len() > 200 {
                u.hw.log.remove(0);
            }
            u.st().set_hw_log(u.hw.log.join("
").into());
        }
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
        load(u);
    }
}

/// A learned button went down or up.
pub fn pressed(u: &mut Ui, name: &str, down: bool) {
    if down {
        u.hw.down.insert(name.to_string());
    } else {
        u.hw.down.remove(name);
    }
    if u.page == "hardware" || u.page == "profile" {
        u.render();
    }
}

pub fn render(u: &mut Ui) {
    let maps: Vec<MapRow> = u.doc["hardwareMaps"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|m| {
            let name = m["KeyName"].as_str().unwrap_or("").to_string();
            let (kind, _) = crate::hardware::describe(m);
            MapRow {
                short: name.chars().take(4).collect::<String>().to_uppercase().into(),
                sub: format!("{}:{}", hex4(&m["VID"]), hex4(&m["PID"])).into(),
                kind: kind.into(),
                down: u.hw.down.contains(&name),
                own: crate::hardware::own_job(m),
                keep: m["KeepOwnJob"].as_bool().unwrap_or(false),
                name: name.into(),
            }
        })
        .collect();
    u.lists.hw_maps.set(maps);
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
    s.set_hw_log(u.hw.log.join("\n").into());
}
