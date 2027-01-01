//! A host's library for a test: titles that nobody sells, their pictures drawn here, and what each
//! row of Home is there for.

use crate::library::{DecodedPoster, LibraryGame, LibraryShared, DESKTOP_ID};
use crate::screens::NOW_MS;
use crate::view::kit::tests::pictures::{logo, picture};
use pf_client_core::library::{ArtKind, Artwork, GameStats};
use std::collections::HashMap;

const HOUR: u64 = 3_600_000;

/// Name, hours since it was last played, hours played, genres, players.
type Of = (&'static str, u64, u64, &'static [&'static str], u8);

/// What was played lately, what a long time ago, and what never.
const TITLES: [Of; 18] = [
    ("Harbour Lights", 2, 41, &["Action", "Roguelike"], 1),
    ("Northwind Trader", 26, 12, &["Strategy"], 1),
    ("Glass Orchard", 60, 7, &["Puzzle"], 2),
    ("Tin Astronaut", 120, 88, &["Action", "Platformer"], 4),
    ("Quiet Rivers", 170, 5, &["Adventure"], 1),
    ("The Lamplighter", 300, 19, &["Adventure", "Puzzle"], 1),
    ("Paper Dragons", 400, 3, &["Platformer"], 4),
    ("Zero Kelvin", 2_400, 64, &["Strategy"], 1),
    ("Moss & Iron", 3_100, 52, &["Action"], 1),
    ("Salt Road", 4_000, 33, &["Adventure"], 2),
    ("Umbra Station", 5_000, 21, &["Puzzle"], 1),
    ("Velvet Engine", 6_000, 16, &["Racing"], 4),
    ("Cinder Choir", 0, 0, &["Rhythm"], 1),
    ("Lowland Radio", 0, 0, &["Adventure"], 1),
    ("Pale Meridian", 0, 0, &["Strategy"], 1),
    ("Copper Tide", 0, 0, &["Action"], 1),
    ("Hollow Parade", 0, 0, &["Platformer"], 2),
    ("Night Ferry", 0, 0, &["Adventure"], 1),
];

/// The titles from the one of this number on are of this platform: collections of one, of two and of
/// three titles, beside those of the stores.
const PLATFORMS: [(usize, &str); 3] = [(17, "Mega Drive"), (15, "SNES"), (12, "PlayStation 3")];

/// The launcher among the titles: it has a mark and no picture.
pub(crate) const LAUNCHER: &str = "launcher:steam";

/// The desktop's tile, then [`TITLES`] and [`LAUNCHER`]. Each title has a cover, a wide picture and a
/// logo, but what `bare` names has a cover alone.
pub(crate) fn games(bare: &[usize]) -> Vec<LibraryGame> {
    let desktop = LibraryGame {
        id: DESKTOP_ID.into(),
        title: "Desktop".into(),
        ..Default::default()
    };
    let title = |(i, of): (usize, &Of)| {
        let (name, ago, hours, genres, players) = *of;
        let url = |has: bool| has.then(|| format!("/{i}"));
        LibraryGame {
            id: id(i),
            title: name.into(),
            store: ["steam", "gog", "heroic"][i % 3].into(),
            genres: genres.iter().map(|g| (*g).to_owned()).collect(),
            players: Some(players),
            platform: (PLATFORMS.iter())
                .find(|(from, _)| i >= *from)
                .map(|(_, name)| (*name).to_owned()),
            stats: (ago > 0).then(|| GameStats {
                last_played_unix_ms: *NOW_MS - ago * HOUR,
                play_time_ms: hours * HOUR,
                launch_count: 3,
                ..Default::default()
            }),
            art: Artwork {
                portrait: url(true),
                hero: url(!bare.contains(&i)),
                logo: url(!bare.contains(&i)),
                header: None,
            },
            ..Default::default()
        }
    };
    let titles = TITLES.iter().enumerate().map(title);
    let launcher = LibraryGame {
        id: LAUNCHER.into(),
        title: "Steam".into(),
        store: "steam".into(),
        launcher: true,
        icon: "steam".into(),
        ..Default::default()
    };
    let all = std::iter::once(desktop).chain(titles);
    all.chain([launcher]).collect()
}

/// Two people on [`shared_box`], and the titles each of them played there, the last one first.
pub(crate) const MARA: &str = "a1b2c3d4e5f6";
pub(crate) const JONAS: &str = "0f1e2d3c4b5a";
pub(crate) const MARA_PLAYED: [usize; 3] = [1, 4, 8];
pub(crate) const JONAS_PLAYED: [usize; 5] = [0, 2, 3, 5, 9];

/// The first twelve of [`TITLES`] on a box that two people share, as its host answers a device that
/// acts as `person`, or as nobody.
pub(crate) fn shared_box(person: Option<&str>) -> Vec<LibraryGame> {
    let row = |(i, g): (usize, LibraryGame)| {
        let by = match i {
            i if MARA_PLAYED.contains(&i) => Some(MARA),
            i if JONAS_PLAYED.contains(&i) => Some(JONAS),
            _ => None,
        };
        let mut stats = serde_json::json!(g.stats.filter(|_| by.is_some()));
        if by.is_some() && by == person {
            stats["mine"] = stats.clone();
        }
        serde_json::json!({
            "id": g.id, "store": g.store, "title": g.title, "genres": g.genres, "art": g.art,
            "stats": stats,
        })
    };
    let titles = games(&[]).into_iter().skip(1).take(12).enumerate();
    let page = serde_json::json!({ "items": titles.map(row).collect::<Vec<_>>() });
    let answer = |_: &str| Ok((200, page.to_string().into_bytes()));
    let (titles, _) = pf_client_core::library::fetch_catalog(person, answer).unwrap();
    titles.iter().map(LibraryGame::from).collect()
}

/// Title number `i`.
pub(crate) fn id(i: usize) -> String {
    format!("steam:{i}")
}

/// Hands `library` the covers of all of [`TITLES`] as they come from a host: a page has one once it
/// asked for it.
pub(crate) fn fetched(library: &LibraryShared) {
    for i in 0..TITLES.len() {
        library.push_art(id(i), png(&picture(i, (300, 450)).0));
    }
}

/// The same, and each decoded too, so that a page has them at once.
pub(crate) fn covers(library: &LibraryShared) {
    fetched(library);
    for i in 0..TITLES.len() {
        let cover = picture(i, (300, 450)).0;
        library.push_decoded(id(i), DecodedPoster::new(cover).unwrap());
    }
}

fn png(image: &skia_safe::Image) -> Vec<u8> {
    let data = image.encode(None, skia_safe::EncodedImageFormat::PNG, 100);
    data.unwrap().as_bytes().to_vec()
}

/// Title `id`'s picture of `kind`, encoded.
pub(crate) fn answer(id: &str, kind: ArtKind) -> Vec<u8> {
    let i: usize = id["steam:".len()..].parse().unwrap();
    let drawn = match kind {
        ArtKind::Logo => logo(TITLES[i].0),
        ArtKind::Cover => picture(i, (600, 900)),
        ArtKind::Wide | ArtKind::Header => picture(i, (1920, 1080)),
    };
    png(&drawn.0)
}

/// Answers what pages ask of the titles' other pictures.
#[derive(Default)]
pub(crate) struct Pictures(HashMap<(String, ArtKind), Vec<u8>>);

impl Pictures {
    /// Says which kinds it was asked for.
    pub(crate) fn serve(&mut self, library: &LibraryShared) -> Vec<ArtKind> {
        let asks = library.take_picture_asks();
        for (id, kind) in &asks {
            let kind = *kind;
            let bytes = (self.0.entry((id.clone(), kind))).or_insert_with(|| answer(id, kind));
            library.push_picture(id, kind, Some(bytes.clone()));
        }
        asks.into_iter().map(|(_, kind)| kind).collect()
    }
}
