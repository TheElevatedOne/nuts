//! 4 x 4 matrices in double precision, row by row as the engine has them: a point is a row and comes first.

pub type Matrix = [f64; 16];

/// From the clip space of a view to that of another one. Points are rows, as in the engine.
pub fn motion(to_clip: &Matrix, shift: [f64; 3], old_to_clip: &Matrix, old_shift: [f64; 3]) -> Option<[f32; 16]> {
    let mut back = inverse(to_clip)?;
    // Between the two is only the difference of the origins.
    for row in 0..4 {
        for axis in 0..3 {
            back[row * 4 + axis] += back[row * 4 + 3] * (old_shift[axis] - shift[axis]);
        }
    }
    Some(multiply(&back, old_to_clip).map(|v| v as f32))
}

pub fn multiply(a: &Matrix, b: &Matrix) -> Matrix {
    std::array::from_fn(|i| (0..4).map(|k| a[i / 4 * 4 + k] * b[k * 4 + i % 4]).sum())
}

fn inverse(m: &Matrix) -> Option<Matrix> {
    let mut a = *m;
    let mut out: Matrix = std::array::from_fn(|i| if i % 5 == 0 { 1.0 } else { 0.0 });
    for column in 0..4 {
        let pivot = (column..4).max_by(|&x, &y| a[x * 4 + column].abs().total_cmp(&a[y * 4 + column].abs()))?;
        if a[pivot * 4 + column].abs() < 1e-30 {
            return None;
        }
        for k in 0..4 {
            a.swap(pivot * 4 + k, column * 4 + k);
            out.swap(pivot * 4 + k, column * 4 + k);
        }
        let scale = 1.0 / a[column * 4 + column];
        for k in 0..4 {
            a[column * 4 + k] *= scale;
            out[column * 4 + k] *= scale;
        }
        for row in (0..4).filter(|&r| r != column) {
            let factor = a[row * 4 + column];
            for k in 0..4 {
                a[row * 4 + k] -= factor * a[column * 4 + k];
                out[row * 4 + k] -= factor * out[column * 4 + k];
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A view that looks along +X with the engine's far-less projection, and the same one turned and moved.
    fn view(angle: f64) -> Matrix {
        let (s, c) = angle.sin_cos();
        let to_view = [-s, 0.0, c, 0.0, c, 0.0, s, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0];
        let to_clip = [1.0, 0.0, 0.0, 0.0, 0.0, 1.78, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 10.0, 0.0];
        multiply(&to_view, &to_clip)
    }

    fn project(point: [f64; 3], m: &Matrix) -> [f64; 3] {
        let p = [point[0], point[1], point[2], 1.0];
        let c: [f64; 4] = std::array::from_fn(|i| (0..4).map(|k| p[k] * m[k * 4 + i]).sum());
        [c[0] / c[3], c[1] / c[3], c[2] / c[3]]
    }

    #[test]
    fn motion_leads_to_the_old_place() {
        let (now, old) = (view(0.10), view(0.07));
        let (shift, old_shift) = ([-160_034.0, -45_414.0, -745_250.0], [-160_030.0, -45_420.0, -745_249.0]);
        let world = [160_934.0, 45_500.0, 745_300.0];
        let at = |shift: [f64; 3]| std::array::from_fn(|i| world[i] + shift[i]);
        let (here, there) = (project(at(shift), &now), project(at(old_shift), &old));
        let moved = project(here, &motion(&now, shift, &old, old_shift).unwrap().map(f64::from));
        for i in 0..3 {
            assert!((moved[i] - there[i]).abs() < 1e-4, "{moved:?} {there:?}");
        }
    }
}
