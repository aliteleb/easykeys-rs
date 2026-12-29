//! GOG's catalogue, for old games neither Steam nor Epic sells any more (Medal
//! of Honor: Allied Assault, Jazz Jackrabbit 2): their cover, background,
//! studio, year and description. Public answers, no account or key.

use super::steamstore::{self, Item, Pictures};
use serde_json::Value;

fn get(url: &str) -> Option<Value> {
    serde_json::from_slice(&crate::update::get(url).ok()?).ok()
}

/// The catalogue's games for a name, as search results; ids "gog:<number>".
/// GOG answers with games that only sound like it too.
fn search(name: &str) -> Vec<Item> {
    let url = format!(
        "https://catalog.gog.com/v1/catalog?query=like:{}&limit=20&countryCode=US&locale=en-US&currencyCode=USD&productType=in:game,pack",
        steamstore::encode(name)
    );
    let Some(v) = get(&url) else { return Vec::new() };
    v["products"].as_array().into_iter().flatten().filter_map(read).collect()
}

fn read(p: &Value) -> Option<Item> {
    let s = |k: &str| p[k].as_str().unwrap_or("").to_string();
    let id = Some(s("id")).filter(|i| !i.is_empty())?;
    let hero = Some(s("galaxyBackgroundImage")).filter(|u| !u.is_empty()).unwrap_or_else(|| s("coverHorizontal"));
    Some(Item {
        appid: format!("gog:{id}"),
        name: super::clean_name(&s("title")),
        developer: p["developers"][0].as_str().unwrap_or("").to_string(),
        // "2004.03.02"
        year: s("releaseDate").get(..4).and_then(|y| y.parse().ok()).unwrap_or(0),
        capsule: s("coverVertical"),
        cover: s("coverVertical"),
        hero,
        ..Default::default()
    })
}

/// The game of this very name (its edition or subtitle apart), with its description.
pub fn find(name: &str) -> Option<Item> {
    let mut tries = vec![name.to_string(), steamstore::base(name)];
    tries.dedup_by(|b, a| *b == steamstore::normalize(a));
    for t in tries.iter().filter(|t| !t.is_empty()) {
        let items = search(t);
        let names: Vec<(String, String)> = items.iter().map(|i| (i.appid.clone(), i.name.clone())).collect();
        let Some(id) = steamstore::best_match(name, &names) else { continue };
        let mut it = items.into_iter().find(|i| i.appid == id)?;
        it.description = describe(id.trim_start_matches("gog:"));
        return Some(it);
    }
    None
}

/// The start of its description, about as long as Steam's short ones.
fn describe(id: &str) -> String {
    let Some(v) = get(&format!("https://api.gog.com/products/{id}?expand=description")) else { return String::new() };
    let html = v["description"]["lead"].as_str().unwrap_or("").replace("<br", " <br").replace("</p>", " </p>");
    let text = steamstore::clean_text(&html).split_whitespace().collect::<Vec<_>>().join(" ");
    shorten(&text, 320)
}

/// Whole sentences up to about `max` letters (at least the first one).
fn shorten(text: &str, max: usize) -> String {
    let mut end = 0;
    for (i, _) in text.match_indices(". ") {
        if end > 0 && i > max {
            break;
        }
        end = i + 1;
    }
    let out = if text.chars().count() <= max || end == 0 { text } else { &text[..end] };
    if out.chars().count() > max * 2 { format!("{}…", out.chars().take(max).collect::<String>().trim_end()) } else { out.to_string() }
}

/// The pictures to choose from, for a result of `find` (its number).
pub fn pictures(id: &str) -> Option<Pictures> {
    let v = get(&format!("https://api.gog.com/v2/games/{id}?locale=en-US"))?;
    let l = &v["_links"];
    // Links with a size to fill in ("…_{formatter}.jpg"): without it, whole.
    let link = |x: &Value| x["href"].as_str().map(|h| h.replace("_{formatter}", "")).filter(|h| !h.is_empty());
    let mut p = Pictures::default();
    p.covers.extend(link(&l["boxArtImage"]).map(|u| (u.clone(), u)));
    for x in [&l["galaxyBackgroundImage"], &l["backgroundImage"]] {
        p.heroes.extend(link(x).map(|u| (u.clone(), u)));
    }
    for s in v["_embedded"]["screenshots"].as_array().into_iter().flatten().take(8) {
        p.heroes.extend(link(&s["_links"]["self"]).map(|u| (u.clone(), u)));
    }
    Some(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_catalogue_entry() {
        let v = serde_json::json!({
            "id": "1207659126", "title": "Medal of Honor™: Allied Assault War Chest", "releaseDate": "2004.03.02",
            "developers": ["Electronic Arts"], "coverVertical": "https://x/c.jpg", "coverHorizontal": "https://x/h.png", "galaxyBackgroundImage": ""
        });
        let it = read(&v).unwrap();
        assert_eq!((it.appid.as_str(), it.name.as_str(), it.year), ("gog:1207659126", "Medal of Honor: Allied Assault War Chest", 2004));
        assert_eq!((it.cover.as_str(), it.hero.as_str()), ("https://x/c.jpg", "https://x/h.png"));
        assert!(read(&serde_json::json!({ "title": "x" })).is_none());
    }

    #[test]
    fn a_short_description() {
        assert_eq!(shorten("One. Two is here. Three.", 40), "One. Two is here. Three.");
        assert_eq!(shorten("One. Two is here. Three goes on for longer.", 18), "One. Two is here.");
        assert_eq!(shorten("سطر طويل بلا نقطة", 5).chars().count(), 6);
    }

    /// Live: cargo test gog_live -- --ignored
    #[test]
    #[ignore]
    fn gog_live() {
        for n in ["Medal of Honor Allied Assault", "Jazz Jackrabbit 2", "Jazz Jackrabbit 2: The Christmas Chronicles", "Assassin's Creed", "Asterix Mega Madness", "Red Alert 2"] {
            let it = find(n);
            println!("{n}: {:?}", it.as_ref().map(|i| (&i.name, i.year, &i.description)));
            if let Some(i) = it {
                let p = pictures(i.appid.trim_start_matches("gog:")).unwrap_or_default();
                println!("   {} covers, {} backgrounds {:?}", p.covers.len(), p.heroes.len(), p.covers.first());
            }
        }
        println!("{:?}", steamstore::search("eFootball PES 2021"));
        for n in ["Mafia III: Definitive Edition", "Kingdom Rush", "Kingdom Rush Frontiers", "Red Alert 2", "Assassin's Creed", "Far Cry 9", "Digital Logic Sim", "Spider man"] {
            println!("steam {n}: {:?}", steamstore::search(n));
        }
    }
}
