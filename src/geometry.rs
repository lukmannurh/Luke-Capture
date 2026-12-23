use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    pub fn new(x: i32, y: i32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn from_corners(x1: i32, y1: i32, x2: i32, y2: i32) -> Self {
        let x = x1.min(x2);
        let y = y1.min(y2);
        Self {
            x,
            y,
            width: x1.abs_diff(x2),
            height: y1.abs_diff(y2),
        }
    }

    pub fn right(self) -> i32 {
        self.x.saturating_add(self.width as i32)
    }

    pub fn bottom(self) -> i32 {
        self.y.saturating_add(self.height as i32)
    }

    pub fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }

    pub fn intersection(self, other: Self) -> Option<Self> {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        if right <= x || bottom <= y {
            None
        } else {
            Some(Self::new(x, y, (right - x) as u32, (bottom - y) as u32))
        }
    }

    pub fn union(self, other: Self) -> Self {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let right = self.right().max(other.right());
        let bottom = self.bottom().max(other.bottom());
        Self::new(x, y, (right - x).max(0) as u32, (bottom - y).max(0) as u32)
    }

    pub fn expanded(self, margin: i32) -> Self {
        Self::new(
            self.x.saturating_sub(margin),
            self.y.saturating_sub(margin),
            self.width.saturating_add((margin.max(0) * 2) as u32),
            self.height.saturating_add((margin.max(0) * 2) as u32),
        )
    }

    pub fn even_dimensions(self) -> Self {
        Self {
            width: even_down(self.width),
            height: even_down(self.height),
            ..self
        }
    }
}

pub fn even_down(value: u32) -> u32 {
    value & !1
}

pub fn even_up(value: u32) -> u32 {
    value.saturating_add(value & 1)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MonitorGeometry {
    pub physical: Rect,
    pub dpi_x: u32,
    pub dpi_y: u32,
}

impl MonitorGeometry {
    pub fn scale_x(self) -> f64 {
        self.dpi_x as f64 / 96.0
    }

    pub fn scale_y(self) -> f64 {
        self.dpi_y as f64 / 96.0
    }

    /// Converts a point in this monitor's logical coordinates to physical
    /// virtual-desktop coordinates. Monitor origins are already physical.
    pub fn logical_to_physical(self, logical_x: f64, logical_y: f64) -> (i32, i32) {
        (
            self.physical.x + (logical_x * self.scale_x()).round() as i32,
            self.physical.y + (logical_y * self.scale_y()).round() as i32,
        )
    }

    pub fn physical_to_logical(self, physical_x: i32, physical_y: i32) -> (f64, f64) {
        (
            (physical_x - self.physical.x) as f64 / self.scale_x(),
            (physical_y - self.physical.y) as f64 / self.scale_y(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_from_reverse_drag() {
        assert_eq!(
            Rect::from_corners(100, 80, 20, 10),
            Rect::new(20, 10, 80, 70)
        );
    }

    #[test]
    fn intersection_across_negative_monitor() {
        let left = Rect::new(-1920, 0, 1920, 1080);
        let selection = Rect::new(-100, 100, 300, 200);
        assert_eq!(
            selection.intersection(left),
            Some(Rect::new(-100, 100, 100, 200))
        );
    }

    #[test]
    fn dpi_150_percent_round_trip() {
        let monitor = MonitorGeometry {
            physical: Rect::new(1920, 0, 2880, 1620),
            dpi_x: 144,
            dpi_y: 144,
        };
        assert_eq!(monitor.logical_to_physical(100.0, 50.0), (2070, 75));
        assert_eq!(monitor.physical_to_logical(2070, 75), (100.0, 50.0));
    }

    #[test]
    fn dirty_rect_union_covers_old_new_and_label_margin() {
        let old = Rect::from_corners(300, 200, 100, 50);
        let new = Rect::from_corners(-20, 400, 180, 120);
        assert_eq!(old.union(new).expanded(28), Rect::new(-48, 22, 376, 406));
    }

    #[test]
    fn even_dimensions_for_encoder() {
        assert_eq!(
            Rect::new(0, 0, 1279, 721).even_dimensions(),
            Rect::new(0, 0, 1278, 720)
        );
        assert_eq!(even_up(1279), 1280);
    }
}
