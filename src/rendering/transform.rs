//! 2D affine transforms for CSS `transform`. A matrix is `[a, b, c, d, e, f]`: a point `(x, y)`
//! maps to `(a*x + c*y + e, b*x + d*y + f)`.

pub type Matrix = [f32; 6];

pub const IDENTITY: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

/// `p ∘ t`: `t` is applied first, then `p`.
pub fn mul(p: Matrix, t: Matrix) -> Matrix {
    [
        p[0] * t[0] + p[2] * t[1],
        p[1] * t[0] + p[3] * t[1],
        p[0] * t[2] + p[2] * t[3],
        p[1] * t[2] + p[3] * t[3],
        p[0] * t[4] + p[2] * t[5] + p[4],
        p[1] * t[4] + p[3] * t[5] + p[5],
    ]
}

pub fn translation(x: f32, y: f32) -> Matrix {
    [1.0, 0.0, 0.0, 1.0, x, y]
}

pub fn apply(m: Matrix, (x, y): (f32, f32)) -> (f32, f32) {
    (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
}

/// The matrix that undoes `m`, or None when `m` flattens space (a zero scale).
pub fn inverse(m: Matrix) -> Option<Matrix> {
    let det = m[0] * m[3] - m[1] * m[2];
    if det.abs() < 1e-9 || !det.is_finite() {
        return None;
    }
    Some([
        m[3] / det,
        -m[1] / det,
        -m[2] / det,
        m[0] / det,
        (m[2] * m[5] - m[3] * m[4]) / det,
        (m[1] * m[4] - m[0] * m[5]) / det,
    ])
}

/// The axis-aligned bounds `[x, y, width, height]` of the rectangle `rect` after `m`.
pub fn bounds(m: Matrix, [x, y, w, h]: [f32; 4]) -> [f32; 4] {
    let corners = [apply(m, (x, y)), apply(m, (x + w, y)), apply(m, (x, y + h)), apply(m, (x + w, y + h))];
    let min_x = corners.iter().map(|c| c.0).fold(f32::MAX, f32::min);
    let min_y = corners.iter().map(|c| c.1).fold(f32::MAX, f32::min);
    let max_x = corners.iter().map(|c| c.0).fold(f32::MIN, f32::max);
    let max_y = corners.iter().map(|c| c.1).fold(f32::MIN, f32::max);
    [min_x, min_y, max_x - min_x, max_y - min_y]
}

/// `m` conjugated by a uniform scale (the page's zoom): the translation scales with it.
pub fn scaled(m: Matrix, factor: f32) -> Matrix {
    [m[0], m[1], m[2], m[3], m[4] * factor, m[5] * factor]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composition_and_inverse_round_trip() {
        let rotate = [0.0, 1.0, -1.0, 0.0, 0.0, 0.0];
        let shift = translation(10.0, 5.0);
        let m = mul(shift, rotate);
        let p = apply(m, (3.0, 2.0));
        assert_eq!(p, (8.0, 8.0));
        let back = apply(inverse(m).unwrap(), p);
        assert!((back.0 - 3.0).abs() < 1e-4 && (back.1 - 2.0).abs() < 1e-4);
        assert!(inverse([0.0; 6]).is_none());
        let b = bounds(rotate, [0.0, 0.0, 10.0, 4.0]);
        assert!((b[2] - 4.0).abs() < 1e-4 && (b[3] - 10.0).abs() < 1e-4);
    }
}
