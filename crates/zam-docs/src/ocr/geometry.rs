use std::ops::{Add, Div, Mul, Sub};

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Add for Point {
    type Output = Self;
    fn add(self, o: Self) -> Self {
        Self::new(self.x + o.x, self.y + o.y)
    }
}
impl Sub for Point {
    type Output = Self;
    fn sub(self, o: Self) -> Self {
        Self::new(self.x - o.x, self.y - o.y)
    }
}
impl Mul<f32> for Point {
    type Output = Self;
    fn mul(self, k: f32) -> Self {
        Self::new(self.x * k, self.y * k)
    }
}
impl Div<f32> for Point {
    type Output = Self;
    fn div(self, k: f32) -> Self {
        Self::new(self.x / k, self.y / k)
    }
}

impl Point {
    pub fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
    fn norm(self) -> f32 {
        self.x.hypot(self.y)
    }
}

fn cross(a: Point, b: Point, c: Point) -> f32 {
    (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)
}

fn area(points: &[Point]) -> f32 {
    let mut a = 0.0;
    for i in 0..points.len() {
        let p = points[i];
        let q = points[(i + 1) % points.len()];
        a += p.x * q.y - q.x * p.y;
    }
    a.abs() * 0.5
}

fn hull(points: &[Point]) -> Vec<Point> {
    let mut p = points.to_vec();
    p.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    p.dedup();
    if p.len() <= 2 {
        return p;
    }
    let mut lower = Vec::with_capacity(p.len());
    for &point in &p {
        while lower.len() >= 2
            && cross(lower[lower.len() - 2], lower[lower.len() - 1], point) <= 0.0
        {
            lower.pop();
        }
        lower.push(point);
    }
    let mut upper = Vec::with_capacity(p.len());
    for &point in p.iter().rev() {
        while upper.len() >= 2
            && cross(upper[upper.len() - 2], upper[upper.len() - 1], point) <= 0.0
        {
            upper.pop();
        }
        upper.push(point);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}

fn order(mut p: [Point; 4]) -> [Point; 4] {
    p.sort_by(|a, b| a.x.total_cmp(&b.x));
    let mut left = [p[0], p[1]];
    left.sort_by(|a, b| a.y.total_cmp(&b.y));
    let mut right = [p[2], p[3]];
    right.sort_by(|a, b| a.y.total_cmp(&b.y));
    [left[0], right[0], right[1], left[1]]
}

pub fn min_box(points: &[Point]) -> ([Point; 4], f32) {
    let h = hull(points);
    if h.is_empty() {
        return ([Point::default(); 4], 0.0);
    }
    if h.len() < 3 {
        let (min_x, max_x) = h
            .iter()
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), p| {
                (a.min(p.x), b.max(p.x))
            });
        let (min_y, max_y) = h
            .iter()
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), p| {
                (a.min(p.y), b.max(p.y))
            });
        return (
            [
                Point::new(min_x, min_y),
                Point::new(max_x, min_y),
                Point::new(max_x, max_y),
                Point::new(min_x, max_y),
            ],
            (max_x - min_x).min(max_y - min_y),
        );
    }
    let mut best: Option<(f32, [Point; 4])> = None;
    for i in 0..h.len() {
        let edge = h[(i + 1) % h.len()] - h[i];
        let length = edge.norm().max(1e-12);
        let ex = edge / length;
        let ey = Point::new(-ex.y, ex.x);
        let r: Vec<Point> = h
            .iter()
            .map(|p| Point::new(p.x * ex.x + p.y * ex.y, p.x * ey.x + p.y * ey.y))
            .collect();
        let min_x = r.iter().map(|p| p.x).fold(f32::INFINITY, f32::min);
        let max_x = r.iter().map(|p| p.x).fold(f32::NEG_INFINITY, f32::max);
        let min_y = r.iter().map(|p| p.y).fold(f32::INFINITY, f32::min);
        let max_y = r.iter().map(|p| p.y).fold(f32::NEG_INFINITY, f32::max);
        let a = (max_x - min_x) * (max_y - min_y);
        if best.as_ref().is_none_or(|(old, _)| a < *old) {
            let back = |p: Point| ex * p.x + ey * p.y;
            best = Some((
                a,
                order([
                    back(Point::new(min_x, min_y)),
                    back(Point::new(max_x, min_y)),
                    back(Point::new(max_x, max_y)),
                    back(Point::new(min_x, max_y)),
                ]),
            ));
        }
    }
    let (_, box4) = best.expect("несколько точек");
    let short = (box4[1] - box4[0]).norm().min((box4[3] - box4[0]).norm());
    (box4, short)
}

pub fn unclip(box4: [Point; 4], ratio: f32) -> [Point; 4] {
    let perimeter = (0..4)
        .map(|i| (box4[(i + 1) % 4] - box4[i]).norm())
        .sum::<f32>();
    let d = area(&box4) * ratio / perimeter.max(1e-6);
    let ex = (box4[1] - box4[0]) / (box4[1] - box4[0]).norm().max(1e-6);
    let ey = (box4[3] - box4[0]) / (box4[3] - box4[0]).norm().max(1e-6);
    [
        box4[0] - ex * d - ey * d,
        box4[1] + ex * d - ey * d,
        box4[2] + ex * d + ey * d,
        box4[3] - ex * d + ey * d,
    ]
}

pub fn score(prob: &[f32], width: usize, height: usize, box4: &[Point; 4]) -> f32 {
    let min_x = box4
        .iter()
        .map(|p| p.x)
        .fold(f32::INFINITY, f32::min)
        .floor()
        .max(0.0) as usize;
    let max_x = box4
        .iter()
        .map(|p| p.x)
        .fold(f32::NEG_INFINITY, f32::max)
        .ceil()
        .min(width.saturating_sub(1) as f32) as usize;
    let min_y = box4
        .iter()
        .map(|p| p.y)
        .fold(f32::INFINITY, f32::min)
        .floor()
        .max(0.0) as usize;
    let max_y = box4
        .iter()
        .map(|p| p.y)
        .fold(f32::NEG_INFINITY, f32::max)
        .ceil()
        .min(height.saturating_sub(1) as f32) as usize;
    let inside = |x: f32, y: f32| {
        (0..4).all(|i| {
            let a = box4[i];
            let b = box4[(i + 1) % 4];
            (b.x - a.x) * (y - a.y) - (b.y - a.y) * (x - a.x) >= 0.0
        })
    };
    let mut sum = 0.0;
    let mut n = 0;
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            if inside(x as f32 + 0.5, y as f32 + 0.5) {
                sum += prob[y * width + x];
                n += 1;
            }
        }
    }
    if n == 0 { 0.0 } else { sum / n as f32 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rectangle_and_unclip() {
        let (b, short) = min_box(&[
            Point::new(2.0, 3.0),
            Point::new(12.0, 3.0),
            Point::new(12.0, 8.0),
            Point::new(2.0, 8.0),
        ]);
        assert_eq!(short, 5.0);
        assert_eq!(area(&b), 50.0);
        assert!(area(&unclip(b, 1.5)) > 50.0);
        let prob = vec![0.8; 20 * 20];
        assert!(score(&prob, 20, 20, &b) > 0.79);
    }
}
