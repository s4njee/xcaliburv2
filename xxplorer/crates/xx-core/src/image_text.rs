//! Text found in a picture (MAC-Q7): which words lie where, and what a selection of them says.

/// A part of the picture: fractions of its width and height, from the top left.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Place {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Place {
    pub fn holds(&self, x: f32, y: f32) -> bool {
        (self.x..=self.x + self.w).contains(&x) && (self.y..=self.y + self.h).contains(&y)
    }

    fn with(&self, other: &Self) -> Self {
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        Self {
            x,
            y,
            w: (self.x + self.w).max(other.x + other.w) - x,
            h: (self.y + self.h).max(other.y + other.h) - y,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    pub text: String,
    /// The line it is on, counted from the first.
    pub line: usize,
    pub place: Place,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Page {
    /// The picture's size as it is shown, in pixels.
    pub size: (u32, u32),
    /// In reading order.
    pub words: Vec<Word>,
}

/// From where the selection began to where it ends, both included.
pub type Selection = (usize, usize);

impl Page {
    pub fn word_at(&self, x: f32, y: f32) -> Option<usize> {
        self.words.iter().position(|word| word.place.holds(x, y))
    }

    /// The whole lines, with the gaps between their words.
    pub fn lines(&self) -> Vec<Place> {
        match self.words.len() {
            0 => Vec::new(),
            n => self.marks((0, n - 1)),
        }
    }

    /// The word a drag to here reaches. A line is kept to more than a column.
    pub fn nearest(&self, x: f32, y: f32) -> Option<usize> {
        let (width, height) = (self.size.0 as f32, self.size.1 as f32);
        let off = |place: &Place| {
            let dx = (place.x - x).max(x - place.x - place.w).max(0.) * width;
            let dy = (place.y - y).max(y - place.y - place.h).max(0.) * height;
            dx.hypot(dy * 3.)
        };
        (0..self.words.len())
            .min_by(|a, b| off(&self.words[*a].place).total_cmp(&off(&self.words[*b].place)))
    }

    fn part(&self, (from, to): Selection) -> &[Word] {
        let (from, to) = (from.min(to), from.max(to));
        self.words.get(from..=to).unwrap_or_default()
    }

    pub fn text(&self, selection: Selection) -> String {
        let mut text = String::new();
        let mut line = None;
        for word in self.part(selection) {
            if let Some(last) = line {
                text.push(if last == word.line { ' ' } else { '\n' });
            }
            text.push_str(&word.text);
            line = Some(word.line);
        }
        text
    }

    /// What to mark for a selection: one place for each of its lines.
    pub fn marks(&self, selection: Selection) -> Vec<Place> {
        let mut marks: Vec<(usize, Place)> = Vec::new();
        for word in self.part(selection) {
            match marks.last_mut() {
                Some((line, place)) if *line == word.line => *place = place.with(&word.place),
                _ => marks.push((word.line, word.place)),
            }
        }
        marks.into_iter().map(|(_, place)| place).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drag_selects_in_reading_order() {
        let word = |text: &str, line: usize, x: f32| Word {
            text: text.into(),
            line,
            place: Place {
                x,
                y: 0.1 + 0.2 * line as f32,
                w: 0.2,
                h: 0.1,
            },
        };
        let page = Page {
            size: (200, 100),
            words: vec![
                word("one", 0, 0.1),
                word("two", 0, 0.4),
                word("three", 1, 0.1),
                word("four", 1, 0.4),
            ],
        };
        assert_eq!(page.word_at(0.2, 0.15), Some(0));
        assert_eq!(page.word_at(0.35, 0.15), None, "between words");
        assert_eq!(page.nearest(0.95, 0.15), Some(1), "past the end of a line");
        assert_eq!(page.nearest(0., 0.9), Some(2));
        assert_eq!(page.text((1, 2)), "two\nthree");
        assert_eq!(page.text((2, 1)), "two\nthree", "backwards too");
        assert_eq!(page.text((2, 3)), "three four");
        assert_eq!(page.text((2, 9)), "");
        let marks = page.marks((0, 2));
        assert_eq!(marks.len(), 2);
        assert!((marks[0].w - 0.5).abs() < 1e-6, "the gap is marked too");
        assert_eq!(page.lines().len(), 2);
        assert_eq!(Page::default().nearest(0.5, 0.5), None);
        assert!(Page::default().lines().is_empty());
    }
}
