//! The treemap: `xx-du`'s layout and cushion shading at two pixels per character cell, one above
//! the other, which the terminal shows with half blocks.

use xx_du::treemap::{LayoutOptions, MapPalette, Rect, Style, layout, render};
use xx_du::{NodeId, Tree};

use crate::view::{View, printable};

#[derive(Clone, Debug)]
pub struct Map {
    pub width: u16,
    /// In lines; the pixels have twice as many rows.
    pub height: u16,
    pub pixels: Vec<[u8; 3]>,
    pub labels: Vec<Label>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Label {
    pub x: u16,
    pub y: u16,
    /// The room it has, in columns.
    pub width: u16,
    pub text: String,
    /// On the selected item.
    pub selected: bool,
}

impl Map {
    /// The upper and lower pixel of a cell.
    pub fn cell(&self, x: u16, y: u16) -> ([u8; 3], [u8; 3]) {
        let at = |row: usize| self.pixels[row * usize::from(self.width) + usize::from(x)];
        (at(usize::from(y) * 2), at(usize::from(y) * 2 + 1))
    }
}

/// The folder `view` shows, with `selected` outlined.
pub fn draw(tree: &Tree, view: &View, width: u16, height: u16, selected: Option<NodeId>) -> Map {
    let (w, h) = (usize::from(width), usize::from(height) * 2);
    let options = LayoutOptions {
        min_area: 2.0,
        // An inset would cost a whole column; the shading tells tiles apart.
        inset_min: f64::INFINITY,
        // One line for a folder's name.
        header_min_w: 10.0,
        header_h: 2.0,
        // Flatter than for a window's pixels: steep cushions on tiles this small are all edge.
        cushion_h: 0.12,
        ..LayoutOptions::default()
    };
    let area = Rect::new(0.0, 0.0, w as f64, h as f64);
    let layout = layout(tree, view.dir, area, view.mode, &options);
    let background = if view.dark { [0x16; 3] } else { [0xf4; 3] };
    let palette = MapPalette::new(view.dark, background);
    let colours: Vec<[u8; 3]> = layout
        .tiles
        .iter()
        .map(|tile| match tile.is_dir {
            true => palette.folder,
            false => palette.class(tile.class),
        })
        .collect();
    let style = Style {
        cushions: true,
        palette,
    };
    let mut pixels: Vec<[u8; 3]> = render(&layout, &colours, &style, w, h, 1.0, 1)
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&[b, g, r, _]| [r, g, b])
        .collect();

    let chosen = selected.and_then(|id| layout.tile_of(id)).map(|t| t.rect);
    if let Some(rect) = chosen {
        outline(
            &mut pixels,
            w,
            h,
            rect,
            if view.dark { [0xff; 3] } else { [0; 3] },
        );
    }
    let labels = layout
        .tiles
        .iter()
        .filter(|tile| tile.depth > 0 && (tile.header || !tile.is_dir))
        .filter_map(|tile| {
            let mut left = tile.rect.x.round();
            let right = (tile.rect.x + tile.rect.w).round();
            let bottom = (tile.rect.y + tile.rect.h).round();
            // The first line that is all the tile's, or the folder's name strip.
            let line = match tile.header {
                true => (tile.rect.y / 2.0).round(),
                false => (tile.rect.y.round() / 2.0).ceil(),
            };
            let is_selected = selected == Some(tile.node);
            if let Some(rect) = chosen
                && tile.rect.x >= rect.x
                && rect.contains(tile.rect.x, tile.rect.y)
            {
                // Keep clear of the outline.
                if left == rect.x.round() {
                    left += 1.0;
                }
                if !is_selected && line * 2.0 + 2.0 >= (rect.y + rect.h).round() {
                    return None;
                }
            }
            let fits = line * 2.0 + 2.0 <= bottom && line < f64::from(height);
            (fits && right - left >= 5.0).then(|| Label {
                x: left as u16,
                y: line as u16,
                width: (right - left) as u16 - 1,
                text: printable(tree.name(tile.node)),
                selected: is_selected,
            })
        })
        .collect();
    Map {
        width,
        height,
        pixels,
        labels,
    }
}

fn outline(pixels: &mut [[u8; 3]], w: usize, h: usize, rect: Rect, colour: [u8; 3]) {
    let (left, top) = (rect.x.round() as usize, rect.y.round() as usize);
    let right = ((rect.x + rect.w).round() as usize).min(w);
    let bottom = ((rect.y + rect.h).round() as usize).min(h);
    for y in top..bottom {
        for x in left..right {
            if y == top || y + 1 == bottom || x == left || x + 1 == right {
                pixels[y * w + x] = colour;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_share_the_area_and_are_labelled() {
        let tree = xx_du::ncdu::import(
            br#"[1,2,{},[{"name":"/r"},
                {"name":"film.mkv","asize":750000,"dsize":750000},
                [{"name":"notes"},{"name":"a.txt","asize":250000,"dsize":250000}]]]"#,
        )
        .unwrap();
        let film = tree.find(std::path::Path::new("/r/film.mkv"));
        let map = draw(&tree, &View::default(), 40, 10, film);
        assert_eq!(map.pixels.len(), 40 * 20);
        let label = |text: &str| map.labels.iter().find(|l| l.text == text);
        assert!(
            label("film.mkv").is_some_and(|l| l.selected),
            "{:?}",
            map.labels
        );
        assert!(
            label("notes").is_some_and(|l| !l.selected),
            "{:?}",
            map.labels
        );
        assert!(label("a.txt").is_some(), "{:?}", map.labels);
        // Three quarters of the width are the film's: its outline ends there.
        assert_eq!(map.cell(0, 0), ([0xff; 3], map.cell(0, 0).1));
        assert_eq!(map.cell(29, 5).0, [0xff; 3]);
        assert_ne!(map.cell(30, 5).0, [0xff; 3]);
    }

    #[test]
    fn any_size_can_be_drawn() {
        let tree =
            xx_du::ncdu::import(br#"[1,2,{},[{"name":"/r"},{"name":"a","dsize":9}]]"#).unwrap();
        for (w, h) in [(0, 0), (1, 1), (0, 5), (5, 0), (200, 1)] {
            let map = draw(&tree, &View::default(), w, h, Some(1));
            assert_eq!(map.pixels.len(), usize::from(w) * usize::from(h) * 2);
        }
    }
}
