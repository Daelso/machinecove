//! Where covers go, and where the lamp moves next. Works in units: the screen is at least 1280 by 800.

pub const HEADER: f32 = 112.0;
pub const FOOTER: f32 = 104.0;
const MARGIN: f32 = 48.0;
const GAP: f32 = 22.0;
const COVER: f32 = 172.0;
/// Room above and below the first section, and for the heading under the waterline.
const TOP: f32 = 18.0;
const SHORE: f32 = 34.0;
const HEADING: f32 = 68.0;
/// With nothing to add, the ship in the cove gets this space.
const EMPTY: f32 = 168.0;
const BOTTOM: f32 = 40.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
}

/// Games to add first, then the games in Steam. A place is an index into that one long list.
#[derive(Debug, Clone, PartialEq)]
pub struct Grid {
    pub columns: usize,
    pub cover: (f32, f32),
    pub waterline: f32,
    pub height: f32,
    view: f32,
    to_add: usize,
    total: usize,
}

impl Grid {
    pub fn new(width: f32, height: f32, to_add: usize, total: usize) -> Self {
        let room = width - 2.0 * MARGIN;
        let columns = ((room + GAP) / (COVER + GAP)).round().max(1.0);
        let w = (room - GAP * (columns - 1.0)) / columns;
        let mut grid = Self {
            columns: columns as usize,
            cover: (w, w * 1.5),
            waterline: 0.0,
            height: 0.0,
            view: (height - HEADER - FOOTER).max(1.0),
            to_add,
            total,
        };
        let above = if to_add == 0 { EMPTY } else { grid.rows(to_add) as f32 * grid.row() - GAP };
        grid.waterline = TOP + above + SHORE;
        grid.height = grid.waterline + HEADING + grid.rows(total - to_add) as f32 * grid.row() + BOTTOM;
        grid
    }

    fn rows(&self, count: usize) -> usize {
        count.div_ceil(self.columns)
    }

    fn row(&self) -> f32 {
        self.cover.1 + GAP
    }

    /// Row and column, with rows counted through both sections.
    fn cell(&self, place: usize) -> (usize, usize) {
        if place < self.to_add {
            (place / self.columns, place % self.columns)
        } else {
            let below = place - self.to_add;
            (self.rows(self.to_add) + below / self.columns, below % self.columns)
        }
    }

    /// The place in a row nearest to a column.
    fn place(&self, row: usize, column: usize) -> usize {
        let above = self.rows(self.to_add);
        let (start, end) = if row < above {
            (row * self.columns, self.to_add)
        } else {
            (self.to_add + (row - above) * self.columns, self.total)
        };
        (start + column).min(end.saturating_sub(1))
    }

    pub fn position(&self, place: usize) -> (f32, f32) {
        let (row, column) = self.cell(place);
        let top = if place < self.to_add {
            TOP + row as f32 * self.row()
        } else {
            self.waterline + HEADING + (row - self.rows(self.to_add)) as f32 * self.row()
        };
        (MARGIN + column as f32 * (self.cover.0 + GAP), top)
    }

    /// `column` is the one the user last chose sideways, so passing a short row does not lose it.
    pub fn go(&self, place: usize, column: &mut usize, step: Step) -> usize {
        if self.total == 0 {
            return 0;
        }
        let (row, now) = self.cell(place);
        let last = self.rows(self.to_add) + self.rows(self.total - self.to_add) - 1;
        let page = ((self.view / self.row()) as usize).max(1);
        let to = match step {
            Step::Left => self.place(row, now.saturating_sub(1)),
            Step::Right => {
                let next = place + 1;
                if next < self.total && self.cell(next).0 == row { next } else { place }
            }
            Step::Up => self.place(row.saturating_sub(1), *column),
            Step::Down => self.place((row + 1).min(last), *column),
            Step::PageUp => self.place(row.saturating_sub(page), *column),
            Step::PageDown => self.place((row + page).min(last), *column),
        };
        if matches!(step, Step::Left | Step::Right) {
            *column = self.cell(to).1;
        }
        to
    }

    pub fn clamp(&self, scroll: f32) -> f32 {
        scroll.clamp(0.0, (self.height - self.view).max(0.0))
    }

    /// The smallest scroll that shows a cover, along with the heading if it is right under one.
    pub fn reveal(&self, place: usize, scroll: f32) -> f32 {
        let y = self.position(place).1;
        let first_below = place >= self.to_add && self.cell(place).0 == self.rows(self.to_add);
        let above = if first_below { HEADING + SHORE } else { GAP };
        let lowest = y + self.cover.1 + GAP - self.view;
        self.clamp(scroll.max(lowest).min(y - above))
    }

    /// Whether a cover is on screen or within a screen of it, so its picture is worth holding.
    pub fn is_near(&self, place: usize, scroll: f32) -> bool {
        let y = self.position(place).1;
        y + self.cover.1 > scroll - self.view && y < scroll + 2.0 * self.view
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn walk(grid: &Grid, from: usize, steps: &[Step]) -> usize {
        let mut column = grid.cell(from).1;
        steps.iter().fold(from, |at, s| grid.go(at, &mut column, *s))
    }

    #[test]
    fn the_empty_cove_and_the_first_games_fit_together_on_every_screen() {
        for (w, h) in [(1280.0, 800.0), (1422.0, 800.0), (1280.0, 960.0)] {
            assert_eq!(Grid::new(w, h, 0, 9).reveal(0, 0.0), 0.0, "{w}x{h}");
        }
    }

    #[test]
    fn covers_fill_the_width_on_a_handheld_and_a_tv() {
        for (w, h, columns) in [(1280.0, 800.0, 6), (1422.0, 800.0, 7)] {
            let g = Grid::new(w, h, 3, 60);
            assert_eq!(g.columns, columns);
            let right = g.position(g.to_add + columns - 1).0 + g.cover.0;
            assert!((right - (w - MARGIN)).abs() < 0.1, "{right}");
        }
    }

    #[test]
    fn moving_crosses_the_waterline_and_keeps_the_column() {
        let g = Grid::new(1280.0, 800.0, 2, 60);
        assert_eq!(walk(&g, 0, &[Step::Down]), 2);
        // From the fifth cover up to a row of two, and back down to the fifth.
        assert_eq!(walk(&g, 6, &[Step::Up]), 1);
        assert_eq!(walk(&g, 6, &[Step::Up, Step::Down]), 6);
        assert_eq!(walk(&g, 6, &[Step::Up, Step::Left, Step::Down]), 2);
    }

    #[test]
    fn edges_hold() {
        let g = Grid::new(1280.0, 800.0, 2, 10);
        assert_eq!(walk(&g, 0, &[Step::Left]), 0);
        assert_eq!(walk(&g, 0, &[Step::Up]), 0);
        assert_eq!(walk(&g, 1, &[Step::Right]), 1, "right must not jump over the waterline");
        assert_eq!(walk(&g, 7, &[Step::Right]), 7, "or to the next row");
        assert_eq!(walk(&g, 7, &[Step::Down]), 9, "a short last row is still reachable");
        assert_eq!(walk(&g, 9, &[Step::Down, Step::PageDown, Step::Right]), 9);
    }

    #[test]
    fn every_cover_can_be_reached_and_is_fully_visible_when_it_is() {
        for (to_add, total) in [(0, 0), (0, 7), (5, 5), (1, 1), (13, 500)] {
            for (w, h) in [(1280.0, 800.0), (1422.0, 800.0), (1280.0, 1000.0)] {
                let g = Grid::new(w, h, to_add, total);
                let (mut at, mut column, mut scroll) = (0, 0, 0.0);
                let mut seen = vec![false; total];
                for _ in 0..total + 2 {
                    for step in [Step::Right; 8].iter().chain(&[Step::Left; 8]).chain(&[Step::Down]) {
                        if let Some(s) = seen.get_mut(at) {
                            *s = true;
                            scroll = g.reveal(at, scroll);
                            let y = g.position(at).1;
                            assert!(y >= scroll && y + g.cover.1 <= scroll + g.view + 0.1, "{at} of {total}");
                            assert!(g.is_near(at, scroll));
                        }
                        at = g.go(at, &mut column, *step);
                    }
                }
                assert!(seen.iter().all(|s| *s), "{to_add} of {total}");
            }
        }
    }
}
