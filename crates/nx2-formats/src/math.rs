//! Minimal 3D math for skeletons and animation: column-major 4x4
//! matrices and quaternions, in f64.

/// Quaternion (x, y, z, w).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Quat(pub [f64; 4]);

impl Quat {
    pub const IDENTITY: Quat = Quat([0.0, 0.0, 0.0, 1.0]);

    /// Rotation X, then Y, then Z about the fixed axes: R = Rz * Ry * Rx.
    pub fn from_euler_xyz(x: f64, y: f64, z: f64) -> Quat {
        let (sx, cx) = (x * 0.5).sin_cos();
        let (sy, cy) = (y * 0.5).sin_cos();
        let (sz, cz) = (z * 0.5).sin_cos();
        Quat([
            sx * cy * cz - cx * sy * sz,
            cx * sy * cz + sx * cy * sz,
            cx * cy * sz - sx * sy * cz,
            cx * cy * cz + sx * sy * sz,
        ])
    }

    pub fn normalized(self) -> Quat {
        let n = self.0.iter().map(|v| v * v).sum::<f64>().sqrt();
        if n < 1e-12 {
            Quat::IDENTITY
        } else {
            Quat(self.0.map(|v| v / n))
        }
    }

    pub fn dot(&self, o: &Quat) -> f64 {
        (0..4).map(|i| self.0[i] * o.0[i]).sum()
    }

    /// Normalized linear interpolation along the shorter arc.
    pub fn nlerp(&self, o: &Quat, t: f64) -> Quat {
        let s = if self.dot(o) < 0.0 { -1.0 } else { 1.0 };
        Quat(std::array::from_fn(|i| {
            self.0[i] * (1.0 - t) + o.0[i] * s * t
        }))
        .normalized()
    }
}

/// Column-major 4x4 matrix: element (row r, column c) is `m[c * 4 + r]`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mat4(pub [f64; 16]);

impl Mat4 {
    pub const IDENTITY: Mat4 = Mat4([
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ]);

    /// T * R * S.
    pub fn from_trs(t: [f64; 3], r: Quat, s: [f64; 3]) -> Mat4 {
        let [x, y, z, w] = r.0;
        let rot = [
            [
                1.0 - 2.0 * (y * y + z * z),
                2.0 * (x * y + z * w),
                2.0 * (x * z - y * w),
            ],
            [
                2.0 * (x * y - z * w),
                1.0 - 2.0 * (x * x + z * z),
                2.0 * (y * z + x * w),
            ],
            [
                2.0 * (x * z + y * w),
                2.0 * (y * z - x * w),
                1.0 - 2.0 * (x * x + y * y),
            ],
        ];
        let mut m = [0.0; 16];
        for c in 0..3 {
            for r in 0..3 {
                m[c * 4 + r] = rot[c][r] * s[c];
            }
        }
        m[12] = t[0];
        m[13] = t[1];
        m[14] = t[2];
        m[15] = 1.0;
        Mat4(m)
    }

    pub fn mul(&self, o: &Mat4) -> Mat4 {
        let (a, b) = (&self.0, &o.0);
        Mat4(std::array::from_fn(|i| {
            let (c, r) = (i / 4, i % 4);
            (0..4).map(|k| a[k * 4 + r] * b[c * 4 + k]).sum()
        }))
    }

    pub fn transform_point(&self, p: [f64; 3]) -> [f64; 3] {
        let m = &self.0;
        std::array::from_fn(|r| m[r] * p[0] + m[4 + r] * p[1] + m[8 + r] * p[2] + m[12 + r])
    }

    /// Direction transform by the inverse transpose, renormalized (normals
    /// and tangents stay perpendicular under non-uniform scale).
    pub fn transform_vector(&self, v: [f64; 3]) -> [f64; 3] {
        let n = match self.inverse() {
            Some(inv) => {
                let i = &inv.0;
                std::array::from_fn(|r| i[r * 4] * v[0] + i[r * 4 + 1] * v[1] + i[r * 4 + 2] * v[2])
            }
            None => v,
        };
        let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        if len < 1e-12 {
            v
        } else {
            n.map(|x| x / len)
        }
    }

    /// Inverse of an affine matrix.
    pub fn inverse(&self) -> Option<Mat4> {
        let m = &self.0;
        let a = |r: usize, c: usize| m[c * 4 + r];
        let det = a(0, 0) * (a(1, 1) * a(2, 2) - a(1, 2) * a(2, 1))
            - a(0, 1) * (a(1, 0) * a(2, 2) - a(1, 2) * a(2, 0))
            + a(0, 2) * (a(1, 0) * a(2, 1) - a(1, 1) * a(2, 0));
        if det.abs() < 1e-14 {
            return None;
        }
        let inv3 = [
            [
                (a(1, 1) * a(2, 2) - a(1, 2) * a(2, 1)) / det,
                (a(0, 2) * a(2, 1) - a(0, 1) * a(2, 2)) / det,
                (a(0, 1) * a(1, 2) - a(0, 2) * a(1, 1)) / det,
            ],
            [
                (a(1, 2) * a(2, 0) - a(1, 0) * a(2, 2)) / det,
                (a(0, 0) * a(2, 2) - a(0, 2) * a(2, 0)) / det,
                (a(0, 2) * a(1, 0) - a(0, 0) * a(1, 2)) / det,
            ],
            [
                (a(1, 0) * a(2, 1) - a(1, 1) * a(2, 0)) / det,
                (a(0, 1) * a(2, 0) - a(0, 0) * a(2, 1)) / det,
                (a(0, 0) * a(1, 1) - a(0, 1) * a(1, 0)) / det,
            ],
        ];
        let t = [a(0, 3), a(1, 3), a(2, 3)];
        let mut out = [0.0; 16];
        for r in 0..3 {
            for c in 0..3 {
                out[c * 4 + r] = inv3[r][c];
            }
            out[12 + r] = -(0..3).map(|k| inv3[r][k] * t[k]).sum::<f64>();
        }
        out[15] = 1.0;
        Some(Mat4(out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: &[f64], b: &[f64]) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-9)
    }

    #[test]
    fn euler_matches_rz_ry_rx() {
        // Rotating +X by 90 degrees about Z gives +Y; about Y first (Rz*Ry)
        // sends +X to -Z, which Z leaves alone.
        let m = Mat4::from_trs(
            [0.0; 3],
            Quat::from_euler_xyz(0.0, 0.0, std::f64::consts::FRAC_PI_2),
            [1.0; 3],
        );
        assert!(close(&m.transform_point([1.0, 0.0, 0.0]), &[0.0, 1.0, 0.0]));
        let m = Mat4::from_trs(
            [0.0; 3],
            Quat::from_euler_xyz(
                0.0,
                std::f64::consts::FRAC_PI_2,
                std::f64::consts::FRAC_PI_2,
            ),
            [1.0; 3],
        );
        assert!(close(
            &m.transform_point([1.0, 0.0, 0.0]),
            &[0.0, 0.0, -1.0]
        ));
        // X applied first: +Y about X by 90 -> +Z, then Z by 90 leaves it.
        let m = Mat4::from_trs(
            [0.0; 3],
            Quat::from_euler_xyz(
                std::f64::consts::FRAC_PI_2,
                0.0,
                std::f64::consts::FRAC_PI_2,
            ),
            [1.0; 3],
        );
        assert!(close(&m.transform_point([0.0, 1.0, 0.0]), &[0.0, 0.0, 1.0]));
    }

    #[test]
    fn inverse_round_trip() {
        let m = Mat4::from_trs(
            [1.0, -2.0, 3.0],
            Quat::from_euler_xyz(0.3, -1.1, 2.0),
            [1.0, 2.0, 0.5],
        );
        let p = [0.25, 4.0, -3.0];
        let back = m.inverse().unwrap().transform_point(m.transform_point(p));
        assert!(close(&back, &p));
        assert!(close(&m.mul(&m.inverse().unwrap()).0, &Mat4::IDENTITY.0));
    }
}
