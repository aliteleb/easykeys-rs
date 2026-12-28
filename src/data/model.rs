//! Typed, read-only views of the profiles and macros in data.db.

use serde_json::Value;

/// A physical input that can be bound: a keyboard key (virtual-key code) or a
/// named mouse/device button ("LButton", "XButton2", "WheelUp", "G305 DPI"…),
/// or a gamepad button ("A", "LB", "Up"…; src/gamepad).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    Kb(u16),
    Mouse(String),
    Pad(String),
}

impl Key {
    pub fn parse(device: &str, key: &str) -> Option<Key> {
        match device {
            "Keyboard" => key.trim().parse::<u16>().ok().filter(|v| *v != 0).map(Key::Kb),
            "Mouse" if !key.trim().is_empty() => Some(Key::Mouse(key.trim().to_string())),
            "Gamepad" if crate::gamepad::is_button(key.trim()) => Some(Key::Pad(key.trim().to_string())),
            _ => None,
        }
    }

    pub fn is_wheel(&self) -> bool {
        matches!(self, Key::Mouse(n) if n == "WheelUp" || n == "WheelDown")
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Key { vk: u16, down: bool },
    Mouse { button: String, down: bool },
    /// `relative`: move by x,y; otherwise move to the screen point x,y.
    Move { relative: bool, x: i32, y: i32 },
    Sleep(u64),
    /// A delay picked at random between the two, each time.
    SleepBetween(u64, u64),
    /// Goes on only while one of these programs (file names, lowercase) is
    /// in front; otherwise the rest of the steps are skipped.
    OnlyIn(Vec<String>),
    LaunchApp { path: String, args: String },
    MuteMic,
    /// Opens the color picker.
    PickColor,
    /// A small built-in tool (src/tools.rs): name, argument.
    Tool(String, String),
}

impl Step {
    /// One macro line, e.g. `Keyboard; 164; Down;` or `MouseMovement; By; 0, 4;`.
    pub fn parse(line: &str) -> Option<Step> {
        let line = line.replace("; ", ";").replace(", ", ",");
        let parts: Vec<&str> = line.split(';').collect();
        let part = |i: usize| parts.get(i).map(|s| s.trim()).unwrap_or("");
        let down = |s: &str| match s {
            "Down" => Some(true),
            "Up" => Some(false),
            _ => None,
        };
        match part(0) {
            "Keyboard" => Some(Step::Key { vk: part(1).parse().ok()?, down: down(part(2))? }),
            // The C# app wrote wheel notches as `Mouse; Wheel; Up;`.
            "Mouse" if part(1) == "Wheel" => Some(Step::Mouse { button: format!("Wheel{}", part(2)), down: true }),
            "Mouse" => Some(Step::Mouse { button: part(1).to_string(), down: down(part(2))? }),
            "MouseMovement" => {
                let (x, y) = part(2).split_once(',')?;
                Some(Step::Move {
                    relative: part(1) != "To",
                    x: x.trim().parse().ok()?,
                    y: y.trim().parse().ok()?,
                })
            }
            "Sleep" => {
                let ms = part(1).parse().ok()?;
                match part(3).parse::<u64>() {
                    Ok(max) if max > ms => Some(Step::SleepBetween(ms, max)),
                    _ => Some(Step::Sleep(ms)),
                }
            }
            "OnlyIn" => Some(Step::OnlyIn(part(1).split('|').map(|a| a.trim().to_lowercase()).filter(|a| !a.is_empty()).collect())),
            "LaunchApp" => Some(Step::LaunchApp { path: part(1).replace('*', ";"), args: part(2).to_string() }),
            "MuteMic" => Some(Step::MuteMic),
            "PickColor" => Some(Step::PickColor),
            "Tool" => Some(Step::Tool(part(1).to_string(), part(2).to_string())),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MacroKind {
    /// Runs once per press.
    NoRepeat,
    /// Runs `repeat_times` times per press.
    RepeatTimes,
    /// Loops while the trigger is held.
    Repeat,
    /// A press turns it on, the next press turns it off: steps for each of
    /// the two, and steps repeated in between.
    Toggle,
    /// On press / while holding / on release.
    Advanced,
}

#[derive(Clone, Debug)]
pub struct Macro {
    pub name: String,
    pub kind: MacroKind,
    /// When the trigger goes down; for Toggle, the press that turns it on.
    pub on_press: Vec<Step>,
    /// Repeated while it's held; for Toggle, while it's on.
    pub while_holding: Vec<Step>,
    /// When it's let go; for Toggle, the press that turns it off.
    pub on_release: Vec<Step>,
    /// Advanced macros: other buttons pressed while the trigger is held run
    /// these steps instead of doing what they normally do.
    pub hold_keys: Vec<(Key, Vec<Step>)>,
}

/// Like the C# version, a script with any line it can't read runs nothing.
fn parse_steps(v: &Value) -> Vec<Step> {
    let Some(lines) = v.as_array() else { return Vec::new() };
    let steps: Option<Vec<Step>> = lines.iter().map(|l| l.as_str().and_then(Step::parse)).collect();
    steps.unwrap_or_default()
}

impl Macro {
    pub fn from_json(v: &Value) -> Option<Macro> {
        let name = v["Name"].as_str()?.to_string();
        let kind = match v["Type"].as_str()? {
            "NoRepeat" => MacroKind::NoRepeat,
            "RepeatTimes" => MacroKind::RepeatTimes,
            "Repeat" => MacroKind::Repeat,
            "Toggle" => MacroKind::Toggle,
            "Advanced" => MacroKind::Advanced,
            _ => return None,
        };
        let mut on_press = parse_steps(&v["OnPress"]);
        if kind == MacroKind::RepeatTimes {
            let times = match &v["RepeatTimes"] {
                Value::Number(n) => n.as_u64().unwrap_or(1),
                Value::String(s) => s.parse().unwrap_or(1),
                _ => 1,
            }
            .clamp(1, 10_000) as usize;
            let once = std::mem::take(&mut on_press);
            on_press = (0..times).flat_map(|_| once.iter().cloned()).collect();
        }
        let (while_holding, on_release, hold_keys) = if kind == MacroKind::Advanced {
            let holds = v["WhileHoldingKeys"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|h| Some((Key::parse(h["Device"].as_str()?, &value_text(&h["Key"]))?, parse_steps(&h["Steps"]))))
                .collect();
            (parse_steps(&v["WhileHolding"]), parse_steps(&v["OnRelease"]), holds)
        } else if kind == MacroKind::Toggle {
            // `OnPress` has always been its repeated steps; the first and the
            // second press came later, with names older versions pass over.
            (std::mem::replace(&mut on_press, parse_steps(&v["OnStart"])), parse_steps(&v["OnStop"]), Vec::new())
        } else {
            (Vec::new(), Vec::new(), Vec::new())
        };
        Some(Macro { name, kind, on_press, while_holding, on_release, hold_keys })
    }
}

#[derive(Clone, Debug)]
pub enum Config {
    /// `from` (one key, or several held together) acts as `to`.
    /// `double`: a single key tapped twice quickly instead (Ctrl, Shift, Alt).
    KeysToKey { from: Vec<Key>, to: Key, double: bool },
    /// `from` runs the named macro.
    KeysToMacro { from: Vec<Key>, macro_name: String, double: bool },
}

fn parse_keys(v: &Value) -> Vec<Key> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|k| Key::parse(k["Device"].as_str()?, &value_text(&k["Key"])))
                .collect()
        })
        .unwrap_or_default()
}

fn value_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

impl Config {
    pub fn from_json(v: &Value) -> Option<Config> {
        let from = parse_keys(&v["FromKeys"]);
        if from.is_empty() {
            return None;
        }
        let double = v["Double"].as_bool().unwrap_or(false) && from.len() == 1;
        match v["Type"].as_str()? {
            "KeysToKey" => {
                let to = Key::parse(v["ToKey"]["Device"].as_str()?, &value_text(&v["ToKey"]["Key"]))?;
                Some(Config::KeysToKey { from, to, double })
            }
            "KeysToMacro" => Some(Config::KeysToMacro { from, macro_name: v["Macro"].as_str()?.to_string(), double }),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Detection {
    None,
    /// Matches the program's full path.
    Location,
    /// Matches the window title.
    Title,
}

#[derive(Clone, Debug)]
pub struct Profile {
    pub name: String,
    pub group: String,
    pub is_default: bool,
    pub detection: Detection,
    pub app_name: String,
    pub app_location: String,
    pub color: String,
    pub configs: Vec<Config>,
}

impl Profile {
    pub fn from_json(v: &Value) -> Option<Profile> {
        let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
        Some(Profile {
            name: v["Name"].as_str()?.to_string(),
            group: s("Group"),
            is_default: match &v["Default"] {
                Value::Bool(b) => *b,
                Value::String(t) => t.eq_ignore_ascii_case("true"),
                _ => false,
            },
            detection: match v["DetectionMethod"].as_str() {
                Some("Location") => Detection::Location,
                Some("Title") => Detection::Title,
                _ => Detection::None,
            },
            app_name: s("AppName"),
            app_location: s("AppLocation"),
            color: s("Color"),
            configs: v["Configurations"]
                .as_array()
                .map(|a| a.iter().filter_map(Config::from_json).collect())
                .unwrap_or_default(),
        })
    }

    pub fn is_builtin(&self) -> bool {
        self.group == "BuiltIn"
    }
}

/// Everything the engine needs, read from the document.
#[derive(Clone, Debug, Default)]
pub struct Model {
    pub profiles: Vec<Profile>,
    pub macros: Vec<Macro>,
}

impl Model {
    pub fn from_doc(doc: &Value) -> Model {
        let list = |k: &str| doc[k].as_array().cloned().unwrap_or_default();
        Model {
            profiles: list("Profiles").iter().filter_map(Profile::from_json).collect(),
            macros: list("Macros").iter().filter_map(Macro::from_json).collect(),
        }
    }

    pub fn macro_named(&self, name: &str) -> Option<&Macro> {
        self.macros.iter().find(|m| m.name == name)
    }

    pub fn system(&self) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.is_builtin() && p.name == "System")
    }

    pub fn desktop(&self) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.is_builtin() && p.is_default)
    }

    pub fn named(&self, name: &str) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.name == name)
    }

    /// The app profile for a foreground window; the last match wins, as before.
    pub fn match_app(&self, path: &str, title: &str) -> Option<&Profile> {
        self.profiles
            .iter()
            .filter(|p| !p.is_builtin() && !p.is_default)
            .filter(|p| match p.detection {
                Detection::Location => !path.is_empty() && p.app_location.eq_ignore_ascii_case(path),
                Detection::Title => !title.is_empty() && p.app_name == title,
                Detection::None => false,
            })
            .last()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn steps_parse_like_the_csharp_version() {
        assert_eq!(Step::parse("Keyboard; 164; Down;"), Some(Step::Key { vk: 164, down: true }));
        assert_eq!(Step::parse("Mouse; LButton; Up;"), Some(Step::Mouse { button: "LButton".into(), down: false }));
        assert_eq!(Step::parse("MouseMovement; By; 0, 4;"), Some(Step::Move { relative: true, x: 0, y: 4 }));
        assert_eq!(Step::parse("Sleep; 25;"), Some(Step::Sleep(25)));
        assert_eq!(Step::parse("Sleep; 25; Fixed; 90;"), Some(Step::SleepBetween(25, 90)));
        assert_eq!(Step::parse("Sleep; 25; ; 90;"), Some(Step::SleepBetween(25, 90)));
        assert_eq!(Step::parse("OnlyIn; Chrome.exe|code.exe;"), Some(Step::OnlyIn(vec!["chrome.exe".into(), "code.exe".into()])));
        assert_eq!(Step::parse("MuteMic;"), Some(Step::MuteMic));
        assert_eq!(
            Step::parse("LaunchApp; C:\\a*b.exe; --x;"),
            Some(Step::LaunchApp { path: "C:\\a;b.exe".into(), args: "--x".into() })
        );
        assert_eq!(Step::parse("Bogus; 1;"), None);
    }

    #[test]
    fn a_bad_line_empties_the_script() {
        let m = Macro::from_json(&json!({"Name": "m", "Type": "NoRepeat", "OnPress": ["Sleep; 5;", "Nope;"]})).unwrap();
        assert!(m.on_press.is_empty());
    }

    #[test]
    fn toggle_has_two_presses_and_a_loop() {
        // As saved before there were steps for the two presses.
        let old = Macro::from_json(&json!({"Name": "m", "Type": "Toggle", "OnPress": ["Sleep; 5;"]})).unwrap();
        assert_eq!((old.on_press.len(), old.while_holding.len(), old.on_release.len()), (0, 1, 0));
        let hold = Macro::from_json(&json!({"Name": "m", "Type": "Toggle", "OnPress": [], "OnStart": ["Keyboard; 86; Down;"], "OnStop": ["Keyboard; 86; Up;"]})).unwrap();
        assert_eq!(hold.on_press, [Step::Key { vk: 86, down: true }]);
        assert!(hold.while_holding.is_empty());
        assert_eq!(hold.on_release, [Step::Key { vk: 86, down: false }]);
    }

    #[test]
    fn repeat_times_unrolls() {
        let m = Macro::from_json(&json!({"Name": "m", "Type": "RepeatTimes", "RepeatTimes": 3, "OnPress": ["Sleep; 5;"]})).unwrap();
        assert_eq!(m.on_press.len(), 3);
    }

    #[test]
    fn configs_parse() {
        let c = Config::from_json(&json!({"Type": "KeysToKey", "FromKeys": [{"Device": "Mouse", "Key": "RButton"}, {"Device": "Mouse", "Key": "LButton"}], "ToKey": {"Device": "Keyboard", "Key": "37"}})).unwrap();
        match c {
            Config::KeysToKey { from, to, .. } => {
                assert_eq!(from, [Key::Mouse("RButton".into()), Key::Mouse("LButton".into())]);
                assert_eq!(to, Key::Kb(37));
            }
            _ => panic!(),
        }
    }

    #[test]
    fn last_matching_app_profile_wins() {
        let doc = json!({"Profiles": [
            {"Name": "a", "Group": "", "DetectionMethod": "Location", "AppLocation": "C:\\X.exe"},
            {"Name": "b", "Group": "", "DetectionMethod": "Title", "AppName": "Win"},
        ]});
        let m = Model::from_doc(&doc);
        assert_eq!(m.match_app("c:\\x.exe", "Win").unwrap().name, "b");
        assert_eq!(m.match_app("c:\\x.exe", "Other").unwrap().name, "a");
        assert!(m.match_app("", "").is_none());
    }
}
