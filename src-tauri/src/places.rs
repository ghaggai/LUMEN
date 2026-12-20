//! Place names for photos that carry GPS: the nearest town from a built-in list of ~170,000 towns and cities
//! (GeoNames data, bundled with the app). Everything happens on the Mac; no location is ever sent anywhere.
use crate::catalogue::{Db, SORT_DATE, VISIBLE_ASSETS};
use flate2::read::GzDecoder;
use rusqlite::{params, Connection};
use serde::Serialize;
use std::{collections::HashMap, io::Read, sync::OnceLock};

static DATA: &[u8] = include_bytes!("../data/places.tsv.gz");
/// A photo further than this from every known town gets no place name.
const MAX_KM: f64 = 100.0;

struct City { name: String, lat: f32, lng: f32, country: u16 }
struct Anchor { name: String, lat: f32, lng: f32, country: u16, pop: u32 }
struct Gazetteer { cities: Vec<City>, anchors: Vec<Anchor>, countries: Vec<(String, String)>, grid: HashMap<(i32, i32), Vec<u32>>, anchor_grid: HashMap<(i32, i32), Vec<u32>> }

#[derive(Debug, Clone, PartialEq)]
pub struct Named { pub city: String, pub country: String }

fn gazetteer() -> &'static Gazetteer {
    static G: OnceLock<Gazetteer> = OnceLock::new();
    G.get_or_init(|| {
        let mut text = String::new();
        let _ = GzDecoder::new(DATA).read_to_string(&mut text);
        let (mut cities, mut anchors, mut countries, mut index) = (Vec::new(), Vec::new(), Vec::new(), HashMap::new());
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix('#') {
                if let Some((code, name)) = rest.split_once('\t') { index.insert(code.to_string(), countries.len() as u16); countries.push((code.to_string(), name.to_string())); }
                continue;
            }
            let f: Vec<&str> = line.split('\t').collect();
            if let Some(name) = line.strip_prefix('@').and_then(|_| f.first()).map(|n| &n[1..]) {
                // Larger places with their population: "@name lat lng country-code-or-=name pop".
                if let [_, lat, lng, cc, pop] = f[..] {
                    let country = match cc.strip_prefix('=') {
                        Some(raw) => *index.entry(format!("={raw}")).or_insert_with(|| { countries.push((cc.to_string(), raw.to_string())); (countries.len() - 1) as u16 }),
                        None => match index.get(cc) { Some(c) => *c, None => continue },
                    };
                    if let (Ok(lat), Ok(lng), Ok(pop)) = (lat.parse::<f32>(), lng.parse::<f32>(), pop.parse::<u32>()) { anchors.push(Anchor { name: name.to_string(), lat, lng, country, pop }); }
                }
                continue;
            }
            if let [name, lat, lng, cc] = f[..] {
                if let (Ok(lat), Ok(lng), Some(c)) = (lat.parse::<f32>(), lng.parse::<f32>(), index.get(cc)) { cities.push(City { name: name.to_string(), lat, lng, country: *c }); }
            }
        }
        let mut grid: HashMap<(i32, i32), Vec<u32>> = HashMap::new();
        for (i, c) in cities.iter().enumerate() { grid.entry((c.lat.floor() as i32, c.lng.floor() as i32)).or_default().push(i as u32); }
        let mut anchor_grid: HashMap<(i32, i32), Vec<u32>> = HashMap::new();
        for (i, a) in anchors.iter().enumerate() { anchor_grid.entry((a.lat.floor() as i32, a.lng.floor() as i32)).or_default().push(i as u32); }
        Gazetteer { cities, anchors, countries, grid, anchor_grid }
    })
}

fn haversine_km(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dlat, dlng) = ((b.0 - a.0).to_radians(), (b.1 - a.1).to_radians());
    let h = (dlat / 2.0).sin().powi(2) + a.0.to_radians().cos() * b.0.to_radians().cos() * (dlng / 2.0).sin().powi(2);
    12742.0 * h.sqrt().asin()
}

/// The nearest known town within 100 km of a coordinate.
pub fn lookup(lat: f64, lng: f64) -> Option<Named> {
    if !(lat.abs() <= 90.0 && lng.abs() <= 180.0) { return None; }
    let g = gazetteer();
    let (cy, cx) = (lat.floor() as i32, lng.floor() as i32);
    // One degree of longitude shrinks towards the poles, so look further sideways there.
    let reach_x = ((MAX_KM / (111.0 * lat.to_radians().cos().max(0.1))).ceil() as i32).clamp(1, 12);
    // A big city claims the photos around it, further out the bigger it is ("Tokyo" for Tokyo Tower, not the ward it stands in).
    let mut anchor: Option<&Anchor> = None;
    for dy in -1..=1 {
        for dx in -reach_x..=reach_x {
            let key = (cy + dy, (cx + dx + 540).rem_euclid(360) - 180);
            for &i in g.anchor_grid.get(&key).map(|v| v.as_slice()).unwrap_or(&[]) {
                let a = &g.anchors[i as usize];
                let reach = 8.0 + 6.0 * (a.pop.max(10_000) as f64 / 10_000.0).log10();
                if haversine_km((lat, lng), (a.lat as f64, a.lng as f64)) <= reach && anchor.map_or(true, |b| a.pop > b.pop) { anchor = Some(a); }
            }
        }
    }
    if let Some(a) = anchor { return Some(Named { city: a.name.clone(), country: g.countries[a.country as usize].1.clone() }); }
    let mut best: Option<(f64, &City)> = None;
    let mut near: Vec<&City> = Vec::new();
    for dy in -1..=1 {
        for dx in -reach_x..=reach_x {
            let key = (cy + dy, (cx + dx + 540).rem_euclid(360) - 180);
            for &i in g.grid.get(&key).map(|v| v.as_slice()).unwrap_or(&[]) {
                let c = &g.cities[i as usize];
                let d = haversine_km((lat, lng), (c.lat as f64, c.lng as f64));
                if d <= MAX_KM && best.map_or(true, |(bd, _)| d < bd) { best = Some((d, c)); }
                if d <= 30.0 { near.push(c); }
            }
        }
    }
    // The list has districts ("Paris 16 Passy"): prefer the town they belong to ("Paris") when it is close by.
    let best = best.map(|(d, c)| {
        let parent = near.iter().filter(|p| p.country == c.country && c.name.len() > p.name.len() && c.name.starts_with(&format!("{} ", p.name))).min_by_key(|p| p.name.len());
        (d, parent.copied().unwrap_or(c))
    });
    best.map(|(_, c)| Named { city: c.name.clone(), country: g.countries[c.country as usize].1.clone() })
}

pub fn init_schema(conn: &Connection) -> rusqlite::Result<()> {
    for column in ["place_city TEXT", "place_country TEXT"] {
        let name = column.split(' ').next().unwrap_or_default();
        if !conn.prepare("SELECT 1 FROM pragma_table_info('asset_metadata') WHERE name=?1")?.exists([name])? {
            conn.execute(&format!("ALTER TABLE asset_metadata ADD COLUMN {column}"), [])?;
        }
    }
    Ok(())
}

/// Names the place of every photo that has GPS but no place yet ('' marks "looked, nothing near").
pub fn resolve_missing(conn: &Connection) -> rusqlite::Result<usize> {
    let todo: Vec<(String, f64, f64)> = {
        let mut s = conn.prepare("SELECT asset_id, latitude, longitude FROM asset_metadata WHERE latitude IS NOT NULL AND longitude IS NOT NULL AND place_city IS NULL")?;
        let rows = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        rows.collect::<Result<_, _>>()?
    };
    if todo.is_empty() { return Ok(0); }
    let tx = conn.unchecked_transaction()?;
    for (id, lat, lng) in &todo {
        let n = lookup(*lat, *lng).unwrap_or(Named { city: String::new(), country: String::new() });
        tx.execute("UPDATE asset_metadata SET place_city=?2, place_country=?3 WHERE asset_id=?1", params![id, n.city, n.country])?;
    }
    tx.commit()?;
    Ok(todo.len())
}

#[derive(Serialize)]
pub struct Place { pub city: String, pub country: String, pub count: i64, pub lat: f64, pub lng: f64, pub cover: Option<String> }

#[derive(Serialize)]
pub struct CountrySummary { pub country: String, pub count: i64 }

#[derive(Serialize)]
pub struct PlacesOverview { pub places: Vec<Place>, pub countries: Vec<CountrySummary>, pub unplaced: i64 }

impl Db {
    pub fn list_places(&self) -> anyhow::Result<PlacesOverview> {
        let conn = self.conn.lock().map_err(|_| anyhow::anyhow!("Database lock poisoned"))?;
        let mut stmt = conn.prepare(&format!("{VISIBLE_ASSETS}
            SELECT m.place_city, m.place_country, COUNT(*), AVG(m.latitude), AVG(m.longitude),
                   (SELECT t.thumbnail_path FROM visible v2 JOIN asset_metadata m2 ON m2.asset_id=v2.id
                      JOIN thumbnails t ON t.asset_id=v2.id
                    WHERE v2.copy_rank=1 AND m2.place_city=m.place_city AND m2.place_country=m.place_country AND t.thumbnail_path IS NOT NULL
                    ORDER BY COALESCE(v2.taken_at, v2.captured_at, '') DESC LIMIT 1)
            FROM visible v JOIN asset_metadata m ON m.asset_id=v.id
            WHERE v.copy_rank=1 AND m.place_city IS NOT NULL AND m.place_city<>''
            GROUP BY m.place_city, m.place_country ORDER BY 3 DESC, 1"))?;
        let places: Vec<Place> = stmt.query_map([], |r| Ok(Place { city: r.get(0)?, country: r.get(1)?, count: r.get(2)?, lat: r.get(3)?, lng: r.get(4)?, cover: r.get(5)? }))?
            .collect::<Result<_, _>>()?;
        let mut by_country: Vec<CountrySummary> = Vec::new();
        for p in &places {
            match by_country.iter_mut().find(|c| c.country == p.country) { Some(c) => c.count += p.count, None => by_country.push(CountrySummary { country: p.country.clone(), count: p.count }) }
        }
        by_country.sort_by(|a, b| b.count.cmp(&a.count).then(a.country.cmp(&b.country)));
        let unplaced: i64 = conn.query_row(&format!("{VISIBLE_ASSETS} SELECT COUNT(*) FROM visible v WHERE v.copy_rank=1 AND NOT EXISTS(SELECT 1 FROM asset_metadata m WHERE m.asset_id=v.id AND m.place_city<>'')"), [], |r| r.get(0))?;
        let _ = SORT_DATE;
        Ok(PlacesOverview { places, countries: by_country, unplaced })
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_nearest_town_and_its_country() {
        assert_eq!(lookup(-1.2921, 36.8219), Some(Named { city: "Nairobi".into(), country: "Kenya".into() }));
        let paris = lookup(48.8584, 2.2945).unwrap();
        assert_eq!((paris.city.as_str(), paris.country.as_str()), ("Paris", "France"));
        assert_eq!(lookup(40.6892, -74.0445).map(|n| (n.city, n.country)), Some(("New York".into(), "United States".into()))); // Statue of Liberty
        assert_eq!(lookup(35.6586, 139.7454).map(|n| n.city), Some("Tokyo".into())); // Tokyo Tower, not its ward
        assert_eq!(lookup(-1.2921, 36.8219).map(|n| n.city), Some("Nairobi".into()));
        assert_eq!(lookup(-33.8568, 151.2153).unwrap().country, "Australia"); // across the dateline-free south
        assert_eq!(lookup(-40.0, -130.0), None); // open South Pacific
        assert_eq!(lookup(200.0, 0.0), None);
    }

    #[test]
    fn works_across_the_antimeridian() {
        // Taveuni, Fiji sits next to 180 degrees.
        assert_eq!(lookup(-16.85, 179.95).map(|n| n.country), Some("Fiji".into()));
        assert_eq!(lookup(-16.85, -179.95).map(|n| n.country), Some("Fiji".into()));
    }
}
