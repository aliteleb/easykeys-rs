//! IGDB (the game database Twitch runs), for "find it online" when Steam and
//! Epic don't have the game. It needs the user's own free key: a Twitch
//! app's Client ID and Client Secret (dev.twitch.tv/console). The access
//! token they give is kept until it runs out.

use super::steamstore::{Item, Pictures};
use serde_json::Value;
use std::sync::Mutex;

/// The user's key: Client ID, Client Secret.
#[derive(Clone, Default)]
pub struct Key {
    pub id: String,
    pub secret: String,
}

impl Key {
    pub fn set(&self) -> bool {
        !self.id.trim().is_empty() && !self.secret.trim().is_empty()
    }
}

/// The access token (for which Client ID), and until when it works.
static TOKEN: Mutex<Option<(String, String, i64)>> = Mutex::new(None);

fn token(key: &Key) -> Result<String, String> {
    let now = super::now();
    if let Some((id, t, until)) = TOKEN.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
        && *id == key.id
        && now < *until
    {
        return Ok(t.clone());
    }
    let url = format!(
        "https://id.twitch.tv/oauth2/token?client_id={}&client_secret={}&grant_type=client_credentials",
        key.id.trim(),
        key.secret.trim()
    );
    let body = crate::update::post(&url, "", &[]).map_err(|_| crate::i18n::tr("IGDB didn't accept the key. Check the Client ID and Client Secret in Settings."))?;
    let v: Value = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
    let t = v["access_token"].as_str().unwrap_or("").to_string();
    if t.is_empty() {
        return Err(crate::i18n::tr("IGDB didn't accept the key. Check the Client ID and Client Secret in Settings."));
    }
    let until = now + v["expires_in"].as_i64().unwrap_or(3600) - 300;
    *TOKEN.lock().unwrap_or_else(|e| e.into_inner()) = Some((key.id.clone(), t.clone(), until));
    Ok(t)
}

fn query(key: &Key, body: &str) -> Result<Vec<Value>, String> {
    let t = token(key)?;
    let headers = format!("Client-ID: {}\r\nAuthorization: Bearer {t}\r\nAccept: application/json\r\n", key.id.trim());
    let out = crate::update::post("https://api.igdb.com/v4/games", &headers, body.as_bytes())?;
    match serde_json::from_slice::<Value>(&out).map_err(|e| e.to_string())? {
        Value::Array(a) => Ok(a),
        _ => Ok(Vec::new()),
    }
}

fn image(id: &str, size: &str) -> String {
    format!("https://images.igdb.com/igdb/image/upload/{size}/{id}.jpg")
}

const FIELDS: &str = "fields name,summary,first_release_date,category,cover.image_id,artworks.image_id,screenshots.image_id,involved_companies.developer,involved_companies.company.name;";

/// Games by name, as search results ("igdb:<id>"), main games first.
pub fn find(key: &Key, name: &str) -> Result<Vec<Item>, String> {
    let q = name.replace(['"', '\\'], " ");
    let rows = query(key, &format!("search \"{q}\"; {FIELDS} limit 10;"))?;
    let mut out: Vec<(bool, Item)> = rows.iter().map(|g| (g["category"].as_i64().unwrap_or(0) != 0, item(g))).filter(|(_, i)| !i.name.is_empty()).collect();
    out.sort_by_key(|(extra, _)| *extra);
    Ok(out.into_iter().map(|(_, i)| i).collect())
}

/// The pictures to choose from, for a result of `find` (its IGDB id).
pub fn pictures(key: &Key, id: &str) -> Option<Pictures> {
    let id: u64 = id.parse().ok()?;
    let g = query(key, &format!("{FIELDS} where id = {id};")).ok()?.into_iter().next()?;
    let mut p = Pictures::default();
    if let Some(c) = g["cover"]["image_id"].as_str() {
        p.covers.push((image(c, "t_cover_big_2x"), image(c, "t_cover_big")));
    }
    for list in ["artworks", "screenshots"] {
        for a in g[list].as_array().into_iter().flatten().take(8) {
            if let Some(i) = a["image_id"].as_str() {
                p.heroes.push((image(i, "t_1080p"), image(i, "t_screenshot_med")));
            }
        }
    }
    Some(p)
}

fn item(g: &Value) -> Item {
    let s = |v: &Value| v.as_str().unwrap_or("").trim().to_string();
    let cover = g["cover"]["image_id"].as_str();
    let hero = g["artworks"][0]["image_id"].as_str().or(g["screenshots"][0]["image_id"].as_str());
    let developer = g["involved_companies"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["developer"].as_bool() == Some(true))
        .filter_map(|c| c["company"]["name"].as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let year = g["first_release_date"].as_i64().map(|t| 1970 + (t / 31_556_952) as i32).unwrap_or(0);
    Item {
        appid: format!("igdb:{}", g["id"].as_u64().unwrap_or(0)),
        name: s(&g["name"]),
        kind: 0,
        description: s(&g["summary"]),
        developer,
        year,
        cover: cover.map(|c| image(c, "t_cover_big_2x")).unwrap_or_default(),
        capsule: cover.map(|c| image(c, "t_cover_big")).unwrap_or_default(),
        hero: hero.map(|h| image(h, "t_1080p")).unwrap_or_default(),
        ..Default::default()
    }
}
