//! Epic's store pages, for a game Steam doesn't sell (Fortnite, Rocket
//! League): its description, studio, year and pictures, read from the
//! store's public content by the game's page name ("rocket-league"). No
//! account or key.

use super::steamstore::{Item as Found, Pictures};
use serde_json::Value;

#[derive(Default, Debug, Clone)]
pub struct Item {
    /// The store page's name ("rocket-league").
    pub slug: String,
    pub name: String,
    pub description: String,
    pub developer: String,
    pub year: i32,
    /// Tall cover, wide background and logo: links ("" when none).
    pub cover: String,
    pub hero: String,
    pub logo: String,
    /// Its other wide pictures (the page's slides and gallery).
    pub more: Vec<String>,
}

/// The store's page name for a title: "Rocket League®" -> "rocket-league".
fn slug(title: &str) -> String {
    let t = title.to_lowercase().replace(['\'', '\u{2019}', '\u{2122}', '\u{ae}'], "").replace('&', " and ");
    let words: Vec<String> = t.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect();
    words.join("-")
}

/// The game's store page, by its title (then without its subtitle).
pub fn item(title: &str) -> Option<Item> {
    let mut tries = vec![slug(title)];
    let cut = [":", " - ", " \u{2013} "].iter().filter_map(|sep| title.find(sep)).min();
    if let Some(i) = cut {
        tries.push(slug(&title[..i]));
    }
    tries.dedup();
    tries.into_iter().filter(|s| !s.is_empty()).find_map(|s| page(&s))
}

/// For the "find it online" window: the game as a search result, its id
/// "epic:<page name>".
pub fn find(title: &str) -> Option<Found> {
    let it = item(title)?;
    Some(Found {
        appid: format!("epic:{}", it.slug),
        name: it.name.clone(),
        kind: 0,
        description: it.description.clone(),
        developer: it.developer.clone(),
        year: it.year,
        cover: it.cover.clone(),
        capsule: it.cover.clone(),
        hero: it.hero.clone(),
        logo: it.logo.clone(),
        ..Default::default()
    })
}

/// The pictures to choose from, for a result of `find` (its page name).
pub fn pictures(slug: &str) -> Option<Pictures> {
    let it = page(slug)?;
    let mut p = Pictures::default();
    if !it.cover.is_empty() {
        p.covers.push((it.cover.clone(), it.cover.clone()));
    }
    for h in std::iter::once(&it.hero).chain(&it.more).filter(|h| !h.is_empty()) {
        if !p.heroes.iter().any(|x| &x.0 == h) {
            p.heroes.push((h.clone(), h.clone()));
        }
    }
    p.logo = it.logo;
    Some(p)
}

fn page(slug: &str) -> Option<Item> {
    let bytes = crate::update::get(&format!("https://store-content-ipv4.ak.epicgames.com/api/en-US/content/products/{slug}")).ok()?;
    let v: Value = serde_json::from_slice(&bytes).ok()?;
    // The game's own page (the others are its extra content and FAQ).
    let page = v["pages"].as_array()?.iter().find(|p| p["type"].as_str() == Some("productHome"))?;
    let d = &page["data"];
    let s = |x: &Value| x.as_str().unwrap_or("").trim().to_string();
    let about = &d["about"];
    let hero = &d["hero"];
    let mut description = s(&about["shortDescription"]);
    if description.is_empty() {
        description = s(&about["description"]);
    }
    let year = s(&d["meta"]["releaseDate"]).get(..4).and_then(|y| y.parse().ok()).unwrap_or(0);
    let cover = [s(&hero["portraitBackgroundImageUrl"]), s(&about["image"]["src"])].into_iter().find(|u| !u.is_empty()).unwrap_or_default();
    let more: Vec<String> = d["carousel"]["items"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|i| s(&i["image"]["src"]))
        .chain(d["gallery"]["galleryImages"].as_array().into_iter().flatten().map(|i| s(&i["src"])))
        .filter(|u| !u.is_empty())
        .take(10)
        .collect();
    let name = [s(&v["productName"]), s(&about["title"])].into_iter().find(|n| !n.is_empty()).unwrap_or_else(|| slug.replace('-', " "));
    let item = Item {
        slug: slug.to_string(),
        name,
        description,
        developer: s(&about["developerAttribution"]),
        year,
        cover,
        hero: s(&hero["backgroundImageUrl"]),
        logo: s(&hero["logoImage"]["src"]),
        more,
    };
    (!item.cover.is_empty() || !item.hero.is_empty() || !item.description.is_empty()).then_some(item)
}

#[cfg(test)]
mod tests {
    #[test]
    fn page_names() {
        assert_eq!(super::slug("Rocket League®"), "rocket-league");
        assert_eq!(super::slug("Assassin's Creed Syndicate"), "assassins-creed-syndicate");
    }
}
