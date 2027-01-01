//! Where every device of the map stands. Hosts stand in rows that are centred on the page, the
//! guests of a host hang below it, and the links run in the free space above each row.

use labtether_ui_state::{Cluster, FleetMap, MapLink};

pub(super) const TILE: f32 = 44.0;
/// Tile, name and a word about a problem.
pub(super) const HEAD: f32 = 86.0;
pub(super) const GUEST: f32 = 28.0;
const ALONE: f32 = 108.0;
const WITH_GUESTS: f32 = 220.0;
/// Free space above a row, where the links run.
const ABOVE: f32 = 36.0;
/// From a tile up to the nearest link, and from there to the next one.
const CHANNEL: f32 = 12.0;
const LANE: f32 = 5.0;
const LANES: usize = 5;
const BELOW: f32 = 20.0;
/// Free space at the left edge, for links from one row to another.
const MARGIN: f32 = 20.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Place {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
    pub row: usize,
}

impl Place {
    /// The middle of the tile. It is the same with and without guests, so a row looks even.
    pub fn center(&self) -> f32 {
        self.left + ALONE / 2.0
    }
}

pub(super) struct MapLayout {
    /// One for each cluster.
    pub places: Vec<Place>,
    pub height: f32,
}

impl MapLayout {
    pub fn new(clusters: &[Cluster], width: f32) -> Self {
        let wide = |cluster: &Cluster| match cluster.guests {
            0 => ALONE,
            _ => WITH_GUESTS,
        };
        let free = (width - 2.0 * MARGIN).max(WITH_GUESTS);
        let mut places = Vec::with_capacity(clusters.len());
        let (mut top, mut first, mut row) = (0.0, 0, 0);
        while first < clusters.len() {
            let mut used = 0.0;
            let count = clusters[first..]
                .iter()
                .take_while(|cluster| {
                    used += wide(cluster);
                    used <= free
                })
                .count()
                .max(1);
            let in_row = &clusters[first..first + count];
            let mut left = MARGIN + (free - in_row.iter().map(wide).sum::<f32>()).max(0.0) / 2.0;
            let most = in_row.iter().map(|cluster| cluster.guests).max();
            top += ABOVE;
            places.extend(in_row.iter().map(|cluster| {
                let place = Place {
                    left,
                    top,
                    width: wide(cluster),
                    height: HEAD + GUEST * cluster.guests as f32,
                    row,
                };
                left += place.width;
                place
            }));
            top += HEAD + GUEST * most.unwrap_or(0) as f32 + BELOW;
            first += count;
            row += 1;
        }
        Self {
            places,
            height: top,
        }
    }

    /// The corners of each link, from the top of one tile to the top of another. A link never
    /// crosses a device, and links that pass the same space run beside each other, so that the
    /// two ends of each can be told. `links` must point into this map.
    pub fn routes(&self, links: &[MapLink]) -> Vec<Vec<(f32, f32)>> {
        let mut order: Vec<usize> = (0..links.len()).collect();
        // Short links stay near the tiles, and the long ones pass over them.
        order.sort_by(|&a, &b| self.reach(&links[a]).total_cmp(&self.reach(&links[b])));
        let mut taken: [Vec<Stretch>; LANES] = Default::default();
        let mut routes = vec![Vec::new(); links.len()];
        for index in order {
            let stretches = self.stretches(&links[index]);
            let lane = taken
                .iter()
                .position(|lane| {
                    !stretches
                        .iter()
                        .any(|stretch| lane.iter().any(|other| stretch.touches(other)))
                })
                .unwrap_or(LANES - 1);
            taken[lane].extend(stretches);
            routes[index] = self.route(&links[index], lane);
        }
        routes
    }

    fn reach(&self, link: &MapLink) -> f32 {
        self.stretches(link)
            .iter()
            .map(|stretch| stretch.to - stretch.from)
            .sum()
    }

    /// The straight parts of a link that other links could lie on.
    fn stretches(&self, link: &MapLink) -> Vec<Stretch> {
        let [a, b] = link.clusters.map(|index| self.places[index]);
        if a.row == b.row {
            return vec![Stretch::new(Some(a.row), a.center(), b.center())];
        }
        vec![
            Stretch::new(Some(a.row), 0.0, a.center()),
            Stretch::new(None, a.top, b.top),
            Stretch::new(Some(b.row), 0.0, b.center()),
        ]
    }

    fn route(&self, link: &MapLink, lane: usize) -> Vec<(f32, f32)> {
        let [from, to] = link.clusters.map(|index| self.places[index]);
        let above = CHANNEL + LANE * lane as f32;
        let (above_from, above_to) = (from.top - above, to.top - above);
        let mut corners = vec![(from.center(), from.top), (from.center(), above_from)];
        if from.row != to.row {
            let edge = MARGIN - 4.0 - 3.0 * lane as f32;
            corners.extend([(edge, above_from), (edge, above_to)]);
        }
        corners.extend([(to.center(), above_to), (to.center(), to.top)]);
        corners
    }
}

/// A straight part of a link above a row of devices, or at the left edge.
struct Stretch {
    row: Option<usize>,
    from: f32,
    to: f32,
}

impl Stretch {
    fn new(row: Option<usize>, a: f32, b: f32) -> Self {
        Self {
            row,
            from: a.min(b),
            to: a.max(b),
        }
    }

    fn touches(&self, other: &Self) -> bool {
        self.row == other.row && self.from <= other.to && other.from <= self.to
    }
}

/// The part of the map that holds only whole clusters of its first row, each with at most
/// `guests` guests.
pub(super) fn first_row(map: &FleetMap, width: f32, guests: usize) -> FleetMap {
    let layout = MapLayout::new(&map.clusters, width);
    let count = layout
        .places
        .iter()
        .take_while(|place| place.row == 0)
        .count();
    let clusters = map.clusters[..count].iter().map(|cluster| Cluster {
        guests: cluster.guests.min(guests),
        ..*cluster
    });
    let links = map.links.iter().filter(|link| link.clusters[1] < count);
    FleetMap {
        clusters: clusters.collect(),
        links: links.copied().collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: devices lie on top of each other or outside the page, or a link runs through one.
    #[test]
    fn nothing_overlaps_at_any_width() {
        let guests = [7, 1, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0];
        let clusters: Vec<Cluster> = guests.map(|guests| Cluster { row: 0, guests }).into();
        for width in [300.0, 640.0, 776.0, 1120.0] {
            let layout = MapLayout::new(&clusters, width);
            let places = &layout.places;
            assert_eq!(places.len(), clusters.len());
            for (index, place) in places.iter().enumerate() {
                assert!(place.left >= MARGIN && place.left + place.width <= width);
                assert!(place.top + place.height <= layout.height);
                for other in &places[index + 1..] {
                    assert!(
                        place.left + place.width <= other.left
                            || place.top + place.height <= other.top,
                        "{width}: {place:?} {other:?}"
                    );
                }
            }
            let links = [[0, 11], [0, 1], [1, 3], [2, 11]].map(|clusters| MapLink {
                clusters,
                nodes: clusters,
            });
            let routes = layout.routes(&links);
            for pair in routes.iter().flat_map(|corners| corners.windows(2)) {
                let (x, y) = ((pair[0].0 + pair[1].0) / 2.0, (pair[0].1 + pair[1].1) / 2.0);
                let hits = |place: &Place| {
                    x > place.left
                        && x < place.left + place.width
                        && y > place.top
                        && y < place.top + place.height
                };
                assert!(!places.iter().any(hits), "{width}: link at {x}, {y}");
            }
            // Two links that pass the same space would read as one.
            assert_ne!(routes[0][1].1, routes[1][1].1, "{width}");
        }
    }
}
