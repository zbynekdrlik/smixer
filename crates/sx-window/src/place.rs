//! Places on the desktop, in pixels.

/// By so many pixels a frame may be larger than Windows says the window is.
#[cfg_attr(not(windows), allow(dead_code))]
const SLACK: u32 = 2;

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

    /// Where this one, the inside of a window, lies in a frame of `width` x
    /// `height` that Windows captured of all of it. The window is as large as its
    /// program is `told`, or, on a scaled screen, as it `really` is there. None
    /// for a frame of another size: that is from before the window got this one.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn in_frame(
        &self,
        told: &Self,
        really: &Self,
        width: u32,
        height: u32,
    ) -> Option<Self> {
        let is_of = |window: &Self| {
            width.abs_diff(window.width) <= SLACK && height.abs_diff(window.height) <= SLACK
        };
        let frame = Self {
            width,
            height,
            ..*told
        };
        if is_of(told) {
            self.in_picture_of(&frame)
        } else if is_of(really) {
            self.as_in(told, &frame).in_picture_of(&frame)
        } else {
            None
        }
    }

    /// This one, which was counted as `one` was, counted as `other` is: the same
    /// thing on the desktop, for one who is told of other pixels.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn as_in(&self, one: &Self, other: &Self) -> Self {
        let scale = |length: i64, from: u32, to: u32| {
            let from = f64::from(from.max(1));
            (length as f64 * f64::from(to) / from).round() as i64
        };
        let place = |place: i32, from: i32, sides: (u32, u32), to: i32| {
            let moved = scale(i64::from(place) - i64::from(from), sides.0, sides.1);
            (moved + i64::from(to)) as i32
        };
        let across = (one.width, other.width);
        let down = (one.height, other.height);
        Self {
            left: place(self.left, one.left, across, other.left),
            top: place(self.top, one.top, down, other.top),
            width: scale(i64::from(self.width), across.0, across.1) as u32,
            height: scale(i64::from(self.height), down.0, down.1) as u32,
        }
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

    #[test]
    fn a_frame_shows_the_window_as_told_or_as_large_as_it_really_is() {
        let told = area(158, 156, 1001, 634);
        let really = area(198, 195, 1252, 792);
        let inside = area(159, 182, 1000, 607);
        let part = |width, height| inside.in_frame(&told, &really, width, height);
        assert_eq!(part(1001, 634), Some(area(1, 26, 1000, 607)));
        assert_eq!(part(1003, 636), Some(area(1, 26, 1000, 607)));
        assert_eq!(part(1252, 792), Some(area(1, 32, 1251, 758)));
        assert_eq!(part(1254, 790), Some(area(1, 32, 1253, 756)));
        // Of the window before it got its size, or half of one and half of the other.
        for (width, height) in [
            (1004, 634),
            (1001, 637),
            (1255, 792),
            (1252, 789),
            (1001, 792),
            (320, 200),
        ] {
            assert_eq!(part(width, height), None, "{width} x {height}");
        }
        assert_eq!(
            inside.in_frame(&told, &told, 1001, 634),
            part(1001, 634),
            "on a screen that is not scaled"
        );
    }

    #[test]
    fn a_place_is_the_same_thing_in_other_pixels() {
        let real = area(125, 250, 1250, 750);
        let told = area(100, 200, 1000, 600);
        assert_eq!(real.as_in(&real, &told), told);
        assert_eq!(told.as_in(&told, &real), real);
        // A frame that cannot be seen, seven pixels at the sides and below.
        let visible = area(134, 250, 1232, 741);
        assert_eq!(visible.as_in(&real, &told), area(107, 200, 986, 593));
        assert_eq!(visible.as_in(&real, &real), visible);
        // Left of the first screen, and an empty one.
        let left = area(-1250, -125, 0, 125);
        assert_eq!(left.as_in(&real, &told), area(-1000, -100, 0, 100));
        assert_eq!(visible.as_in(&area(0, 0, 0, 0), &told).width, 1_232_000);
    }
}
