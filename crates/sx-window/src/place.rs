//! Places on the desktop, in pixels.

/// A place in the plug-in's window, counted from the upper left corner of the
/// plug-in's part of it. A menu that sticks out has places outside, also
/// negative ones.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Spot {
    pub x: i32,
    pub y: i32,
}

/// A rectangle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Area {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
}

impl Area {
    pub(crate) fn right(&self) -> i32 {
        self.left.saturating_add_unsigned(self.width)
    }

    pub(crate) fn bottom(&self) -> i32 {
        self.top.saturating_add_unsigned(self.height)
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn has(&self, spot: Spot) -> bool {
        (self.left..self.right()).contains(&spot.x) && (self.top..self.bottom()).contains(&spot.y)
    }

    /// The smallest one with both in it.
    pub(crate) fn with(&self, other: &Self) -> Self {
        let left = self.left.min(other.left);
        let top = self.top.min(other.top);
        Self {
            left,
            top,
            width: self.right().max(other.right()).abs_diff(left),
            height: self.bottom().max(other.bottom()).abs_diff(top),
        }
    }

    /// Where this one lies in a picture of `whole`, cut at its right and lower
    /// edge. None when it starts outside, or nothing of it is left.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn in_picture_of(&self, whole: &Self) -> Option<Self> {
        let left = u32::try_from(self.left.checked_sub(whole.left)?).ok()?;
        let top = u32::try_from(self.top.checked_sub(whole.top)?).ok()?;
        let width = self.width.min(whole.width.checked_sub(left)?);
        let height = self.height.min(whole.height.checked_sub(top)?);
        (width > 0 && height > 0).then_some(Self {
            left: left.cast_signed(),
            top: top.cast_signed(),
            width,
            height,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(left: i32, top: i32, width: u32, height: u32) -> Area {
        Area {
            left,
            top,
            width,
            height,
        }
    }

    #[test]
    fn the_right_and_the_lower_edge_are_outside() {
        let area = area(10, -20, 5, 7);
        for (x, y, inside) in [
            (10, -20, true),
            (14, -14, true),
            (9, -20, false),
            (15, -20, false),
            (10, -21, false),
            (10, -13, false),
        ] {
            assert_eq!(area.has(Spot { x, y }), inside, "{x}, {y}");
        }
    }

    #[test]
    fn a_menu_that_sticks_out_makes_it_larger_on_that_side() {
        let window = area(100, 100, 200, 50);
        assert_eq!(window.with(&area(150, 110, 20, 20)), window);
        assert_eq!(
            window.with(&area(280, 140, 40, 60)),
            area(100, 100, 220, 100)
        );
        assert_eq!(window.with(&area(-10, 60, 20, 20)), area(-10, 60, 310, 90));
    }

    #[test]
    fn the_inside_of_a_window_lies_in_the_picture_of_all_of_it() {
        let window = area(-8, 100, 216, 139);
        let inside = area(0, 131, 200, 100);
        assert_eq!(inside.in_picture_of(&window), Some(area(8, 31, 200, 100)));
        assert_eq!(window.in_picture_of(&window), Some(area(0, 0, 216, 139)));

        let large = area(0, 131, 400, 400);
        assert_eq!(large.in_picture_of(&window), Some(area(8, 31, 208, 108)));
        for outside in [
            area(-9, 131, 200, 100),
            area(0, 99, 200, 100),
            area(208, 131, 1, 1),
            area(0, 239, 1, 1),
            area(300, 131, 1, 1),
            area(0, 300, 1, 1),
        ] {
            assert_eq!(outside.in_picture_of(&window), None, "{outside:?}");
        }
    }
}
