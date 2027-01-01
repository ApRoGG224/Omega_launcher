// Character geometry, software rasterizer, and roaming physics.

use image::{Rgba, RgbaImage};
use std::collections::HashSet;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Vec3 {
    #[inline]
    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }

    #[inline]
    pub fn sub(self, o: Self) -> Self {
        Self::new(self.x - o.x, self.y - o.y, self.z - o.z)
    }

    #[inline]
    pub fn scale(self, s: f32) -> Self {
        Self::new(self.x * s, self.y * s, self.z * s)
    }

    #[inline]
    pub fn dot(self, o: Self) -> f32 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }

    #[inline]
    pub fn cross(self, o: Self) -> Self {
        Self::new(
            self.y * o.z - self.z * o.y,
            self.z * o.x - self.x * o.z,
            self.x * o.y - self.y * o.x,
        )
    }

    #[inline]
    pub fn len(self) -> f32 {
        self.dot(self).sqrt()
    }

    #[inline]
    pub fn normalize(self) -> Self {
        let l = self.len();
        if l > 1e-6 {
            self.scale(1.0 / l)
        } else {
            self
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Mat4 {
    pub m: [f32; 16], // column-major
}

impl Mat4 {
    pub fn identity() -> Self {
        let mut m = [0.0; 16];
        m[0] = 1.0;
        m[5] = 1.0;
        m[10] = 1.0;
        m[15] = 1.0;
        Self { m }
    }

    pub fn translation(x: f32, y: f32, z: f32) -> Self {
        let mut r = Self::identity();
        r.m[12] = x;
        r.m[13] = y;
        r.m[14] = z;
        r
    }

    pub fn rot_x(a: f32) -> Self {
        let (s, c) = a.sin_cos();
        let mut r = Self::identity();
        r.m[5] = c;
        r.m[6] = s;
        r.m[9] = -s;
        r.m[10] = c;
        r
    }

    pub fn rot_y(a: f32) -> Self {
        let (s, c) = a.sin_cos();
        let mut r = Self::identity();
        r.m[0] = c;
        r.m[2] = -s;
        r.m[8] = s;
        r.m[10] = c;
        r
    }

    pub fn rot_z(a: f32) -> Self {
        let (s, c) = a.sin_cos();
        let mut r = Self::identity();
        r.m[0] = c;
        r.m[1] = s;
        r.m[4] = -s;
        r.m[5] = c;
        r
    }

    pub fn mul(self, rhs: Self) -> Self {
        let mut out = [0.0; 16];
        for col in 0..4 {
            for row in 0..4 {
                out[col * 4 + row] = self.m[row] * rhs.m[col * 4]
                    + self.m[4 + row] * rhs.m[col * 4 + 1]
                    + self.m[8 + row] * rhs.m[col * 4 + 2]
                    + self.m[12 + row] * rhs.m[col * 4 + 3];
            }
        }
        Self { m: out }
    }

    #[inline]
    pub fn transform_point(self, v: Vec3) -> Vec3 {
        Vec3::new(
            self.m[0] * v.x + self.m[4] * v.y + self.m[8] * v.z + self.m[12],
            self.m[1] * v.x + self.m[5] * v.y + self.m[9] * v.z + self.m[13],
            self.m[2] * v.x + self.m[6] * v.y + self.m[10] * v.z + self.m[14],
        )
    }
}

#[derive(Clone, Copy)]
pub(crate) enum FaceFill<'a> {
    Texture {
        img: &'a RgbaImage,
        u0: f32,
        v0: f32,
        u1: f32,
        v1: f32,
        flip_x: bool,
    },
    Solid([u8; 4]),
}

// Every corner is attached to one joint. Bending limbs share the middle ring.
pub(crate) const JOINT_COUNT: usize = 18;
pub(crate) type Transforms = [Mat4; JOINT_COUNT];

#[derive(Clone, Copy)]
pub(crate) struct Joint(pub usize);

const BODY: Joint = Joint(0);
const HEAD: Joint = Joint(1);
const CAPE: Joint = Joint(2);
const LEFT_ARM: [Joint; 3] = [Joint(3), Joint(4), Joint(5)];
const RIGHT_ARM: [Joint; 3] = [Joint(6), Joint(7), Joint(8)];
const LEFT_LEG: [Joint; 3] = [Joint(9), Joint(10), Joint(11)];
const RIGHT_LEG: [Joint; 3] = [Joint(12), Joint(13), Joint(14)];
const STARS: [Joint; 3] = [Joint(15), Joint(16), Joint(17)];

#[derive(Clone, Copy)]
pub(crate) struct Corner {
    pub point: Vec3,
    pub joint: Joint,
}

impl Joint {
    fn corner(self, point: Vec3) -> Corner {
        Corner { point, joint: self }
    }
}

/// Reusable software rasterizer buffers avoiding heap allocations per animation tick.
pub struct SoftRasterizer {
    pub width: u32,
    pub height: u32,
    pub color: Vec<u8>,
    pub zbuf: Vec<f32>,
    pub fov_tan: f32,
    pub tint: [f32; 3],
    transforms: Transforms,
}

impl SoftRasterizer {
    pub fn new(width: u32, height: u32, fov_deg: f32) -> Self {
        let len = (width as usize) * (height as usize);
        Self {
            width,
            height,
            color: vec![0u8; len * 4],
            zbuf: vec![f32::INFINITY; len],
            fov_tan: (fov_deg.to_radians() * 0.5).tan(),
            tint: [1.0, 1.0, 1.0],
            transforms: [Mat4::identity(); JOINT_COUNT],
        }
    }

    pub fn resize_clear(&mut self, width: u32, height: u32) {
        self.width = width;
        self.height = height;
        let len = (width as usize) * (height as usize);
        if self.zbuf.len() != len {
            self.color.resize(len * 4, 0);
            self.zbuf.resize(len, f32::INFINITY);
        }
        self.color.fill(0);
        self.zbuf.fill(f32::INFINITY);
    }

    #[inline]
    fn project(
        &self,
        cam_p: Vec3,
    ) -> (f32, f32, f32) {
        let depth = (-cam_p.z).max(0.2);
        let aspect = self.width as f32 / (self.height.max(1) as f32);
        let ndc_x = cam_p.x / (depth * self.fov_tan * aspect);
        let ndc_y = cam_p.y / (depth * self.fov_tan);
        let sx = (ndc_x * 0.5 + 0.5) * self.width as f32;
        let sy = (0.5 - ndc_y * 0.5) * self.height as f32;
        (sx, sy, depth)
    }
}

fn face_shade(p0: Vec3, p1: Vec3, p3: Vec3, double_sided: bool) -> Option<f32> {
    // Winding is (TL, TR, BR, BL). The camera looks toward -Z from the origin.
    let normal = p3.sub(p0).cross(p1.sub(p0)).normalize();
    let facing = normal.dot(p0.scale(-1.0));
    if !double_sided && facing <= 0.0 {
        return None;
    }
    let normal = if facing < 0.0 {
        normal.scale(-1.0)
    } else {
        normal
    };
    let light = Vec3::new(0.42, 0.72, 0.55).normalize();
    Some((0.64 + normal.dot(light).max(0.0) * 0.42).min(1.06))
}

impl CharacterGeometry for SoftRasterizer {
    fn draw_quad(
        &mut self,
        corners: [Corner; 4],
        fill: FaceFill<'_>,
        double_sided: bool,
    ) {
        let [p0, p1, p2, p3] = corners.map(|corner| {
            self.transforms[corner.joint.0].transform_point(corner.point)
        });
        let Some(shade) = face_shade(p0, p1, p3, double_sided) else {
            return;
        };

        let (x0, y0, z0) = self.project(p0);
        let (x1, y1, z1) = self.project(p1);
        let (x2, y2, z2) = self.project(p2);
        let (x3, y3, z3) = self.project(p3);

        self.raster_tri(
            (x0, y0, z0, 0.0, 0.0),
            (x1, y1, z1, 1.0, 0.0),
            (x2, y2, z2, 1.0, 1.0),
            shade,
            fill,
        );
        self.raster_tri(
            (x0, y0, z0, 0.0, 0.0),
            (x2, y2, z2, 1.0, 1.0),
            (x3, y3, z3, 0.0, 1.0),
            shade,
            fill,
        );
    }
}

impl SoftRasterizer {
    fn raster_tri(
        &mut self,
        a: (f32, f32, f32, f32, f32),
        b: (f32, f32, f32, f32, f32),
        c: (f32, f32, f32, f32, f32),
        shade: f32,
        fill: FaceFill<'_>,
    ) {
        let min_x = a.0.min(b.0).min(c.0).floor().max(0.0) as i32;
        let max_x = a.0.max(b.0).max(c.0).ceil().min((self.width as f32) - 1.0) as i32;
        let min_y = a.1.min(b.1).min(c.1).floor().max(0.0) as i32;
        let max_y = a.1.max(b.1).max(c.1).ceil().min((self.height as f32) - 1.0) as i32;
        if min_x > max_x || min_y > max_y {
            return;
        }

        let area = (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0);
        if area.abs() < 1e-4 {
            return;
        }
        let inv_area = 1.0 / area;
        let w = self.width as i32;

        let inv_z0 = 1.0 / a.2;
        let inv_z1 = 1.0 / b.2;
        let inv_z2 = 1.0 / c.2;

        for py in min_y..=max_y {
            let cy = py as f32 + 0.5;
            for px in min_x..=max_x {
                let cx = px as f32 + 0.5;
                let w0 = ((b.0 - cx) * (c.1 - cy) - (b.1 - cy) * (c.0 - cx)) * inv_area;
                let w1 = ((c.0 - cx) * (a.1 - cy) - (c.1 - cy) * (a.0 - cx)) * inv_area;
                let w2 = 1.0 - w0 - w1;
                if w0 < -0.001 || w1 < -0.001 || w2 < -0.001 {
                    continue;
                }

                let inv_z = w0 * inv_z0 + w1 * inv_z1 + w2 * inv_z2;
                if inv_z <= 0.0 {
                    continue;
                }
                let depth = 1.0 / inv_z;
                let idx = (py * w + px) as usize;
                if depth >= self.zbuf[idx] {
                    continue;
                }

                let rgba: Rgba<u8> = match fill {
                    FaceFill::Solid(c) => Rgba(c),
                    FaceFill::Texture {
                        img,
                        u0,
                        v0,
                        u1,
                        v1,
                        flip_x,
                    } => {
                        let s = (w0 * a.3 * inv_z0 + w1 * b.3 * inv_z1 + w2 * c.3 * inv_z2) * depth;
                        let t = (w0 * a.4 * inv_z0 + w1 * b.4 * inv_z1 + w2 * c.4 * inv_z2) * depth;
                        let u_lerp = if flip_x {
                            u1 + (u0 - u1) * s.clamp(0.0, 0.999)
                        } else {
                            u0 + (u1 - u0) * s.clamp(0.0, 0.999)
                        };
                        let v_lerp = v0 + (v1 - v0) * t.clamp(0.0, 0.999);
                        let tx = (u_lerp.floor() as i32).clamp(0, img.width() as i32 - 1) as u32;
                        let ty = (v_lerp.floor() as i32).clamp(0, img.height() as i32 - 1) as u32;
                        *img.get_pixel(tx, ty)
                    }
                };

                if rgba[3] < 24 {
                    continue;
                }

                self.zbuf[idx] = depth;
                let p = idx * 4;
                self.color[p] = ((rgba[0] as f32) * shade * self.tint[0]).clamp(0.0, 255.0) as u8;
                self.color[p + 1] =
                    ((rgba[1] as f32) * shade * self.tint[1]).clamp(0.0, 255.0) as u8;
                self.color[p + 2] =
                    ((rgba[2] as f32) * shade * self.tint[2]).clamp(0.0, 255.0) as u8;
                self.color[p + 3] = rgba[3];
            }
        }
    }
}

pub(crate) trait CharacterGeometry {
    fn draw_quad(
        &mut self,
        corners: [Corner; 4],
        fill: FaceFill<'_>,
        double_sided: bool,
    );

    fn draw_solid_box(
        &mut self,
        joint: Joint,
        cx: f32,
        cy: f32,
        cz: f32,
        sx: f32,
        sy: f32,
        sz: f32,
        color: [u8; 4],
    ) {
        let hx = sx * 0.5;
        let hy = sy * 0.5;
        let hz = sz * 0.5;
        let verts = [
            joint.corner(Vec3::new(cx - hx, cy - hy, cz + hz)), // 0 flb
            joint.corner(Vec3::new(cx + hx, cy - hy, cz + hz)), // 1 frb
            joint.corner(Vec3::new(cx + hx, cy + hy, cz + hz)), // 2 frt
            joint.corner(Vec3::new(cx - hx, cy + hy, cz + hz)), // 3 flt
            joint.corner(Vec3::new(cx - hx, cy - hy, cz - hz)), // 4 blb
            joint.corner(Vec3::new(cx + hx, cy - hy, cz - hz)), // 5 brb
            joint.corner(Vec3::new(cx + hx, cy + hy, cz - hz)), // 6 brt
            joint.corner(Vec3::new(cx - hx, cy + hy, cz - hz)), // 7 blt
        ];
        let fill = FaceFill::Solid(color);
        let faces = [
            (3, 2, 1, 0), // front
            (6, 7, 4, 5), // back
            (7, 3, 0, 4), // left
            (2, 6, 5, 1), // right
            (7, 6, 2, 3), // top
            (0, 1, 5, 4), // bottom
        ];
        for (a, b, c, d) in faces {
            self.draw_quad([verts[a], verts[b], verts[c], verts[d]], fill, false);
        }
    }

    /// Renders a continuous 2-segment skinned limb (top, shared joint ring at bend/2, bottom at bend)
    /// so bent knees and elbows stay watertight with zero gaps.
    #[allow(clippy::too_many_arguments)]
    fn draw_mc_skinned_limb(
        &mut self,
        joints: [Joint; 3],
        img: &RgbaImage,
        sx: f32,
        sy: f32,
        sz: f32,
        u: f32,
        v: f32,
        uw: f32,
        uh: f32,
        ud: f32,
        double_sided: bool,
    ) {
        let hx = sx * 0.5;
        let hz = sz * 0.5;
        let pad_y = (sy - uh) * 0.5;
        let top_y = pad_y;
        let joint_y = -uh * 0.5;
        let bot_y = joint_y - pad_y;

        let ring = |joint: Joint, y: f32| {
            [
                joint.corner(Vec3::new(-hx, y, hz)),  // 0 FL
                joint.corner(Vec3::new(hx, y, hz)),   // 1 FR
                joint.corner(Vec3::new(hx, y, -hz)),  // 2 BR
                joint.corner(Vec3::new(-hx, y, -hz)), // 3 BL
            ]
        };

        let top = ring(joints[0], top_y);
        let mid = ring(joints[1], 0.0);
        let bot = ring(joints[2], bot_y);

        let st = v + ud;
        let smid = st + uh * 0.5;
        let sbot = st + uh;

        // (left_col, right_col, u0, u1) ordered so (p3 - p0) x (p1 - p0) points outward
        let side_specs = [
            (0usize, 1usize, u + ud, u + ud + uw),                     // Front (+Z)
            (2usize, 3usize, u + ud + uw + ud, u + ud + uw * 2.0 + ud), // Back (-Z)
            (3usize, 0usize, u, u + ud),                               // Left (-X)
            (1usize, 2usize, u + ud + uw, u + ud + uw + ud),           // Right (+X)
        ];

        for &(a, b, u0, u1) in &side_specs {
            self.draw_quad(
                [top[a], top[b], mid[b], mid[a]],
                FaceFill::Texture { img, u0, v0: st, u1, v1: smid, flip_x: false },
                double_sided,
            );
            self.draw_quad(
                [mid[a], mid[b], bot[b], bot[a]],
                FaceFill::Texture { img, u0, v0: smid, u1, v1: sbot, flip_x: false },
                double_sided,
            );
        }

        // Top (+Y) & Bottom (-Y) caps
        self.draw_quad(
            [top[3], top[2], top[1], top[0]],
            FaceFill::Texture { img, u0: u + ud, v0: v, u1: u + ud + uw, v1: v + ud, flip_x: false },
            double_sided,
        );
        self.draw_quad(
            [bot[0], bot[1], bot[2], bot[3]],
            FaceFill::Texture {
                img,
                u0: u + ud + uw,
                v0: v,
                u1: u + ud + uw * 2.0,
                v1: v + ud,
                flip_x: false,
            },
            double_sided,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_mc_box(
        &mut self,
        joint: Joint,
        img: &RgbaImage,
        cx: f32,
        cy: f32,
        cz: f32,
        sx: f32,
        sy: f32,
        sz: f32,
        u: f32,
        v: f32,
        uw: f32,
        uh: f32,
        ud: f32,
        double_sided: bool,
    ) {
        let hx = sx * 0.5;
        let hy = sy * 0.5;
        let hz = sz * 0.5;
        let verts = [
            joint.corner(Vec3::new(cx - hx, cy - hy, cz + hz)),
            joint.corner(Vec3::new(cx + hx, cy - hy, cz + hz)),
            joint.corner(Vec3::new(cx + hx, cy + hy, cz + hz)),
            joint.corner(Vec3::new(cx - hx, cy + hy, cz + hz)),
            joint.corner(Vec3::new(cx - hx, cy - hy, cz - hz)),
            joint.corner(Vec3::new(cx + hx, cy - hy, cz - hz)),
            joint.corner(Vec3::new(cx + hx, cy + hy, cz - hz)),
            joint.corner(Vec3::new(cx - hx, cy + hy, cz - hz)),
        ];

        let st = v + ud;
        let sb = st + uh;

        let faces = [
            (3, 2, 1, 0, u + ud, st, u + ud + uw, sb),                           // Front (+Z)
            (6, 7, 4, 5, u + ud + uw + ud, st, u + ud + uw + ud + uw, sb),       // Back (-Z)
            (7, 3, 0, 4, u, st, u + ud, sb),                                     // Left (-X)
            (2, 6, 5, 1, u + ud + uw, st, u + ud + uw + ud, sb),                 // Right (+X)
            (7, 6, 2, 3, u + ud, v, u + ud + uw, v + ud),                        // Top (+Y)
            (0, 1, 5, 4, u + ud + uw, v, u + ud + uw * 2.0, v + ud),             // Bottom (-Y)
        ];
        for (a, b, c, d, u0, v0, u1, v1) in faces {
            self.draw_quad(
                [verts[a], verts[b], verts[c], verts[d]],
                FaceFill::Texture { img, u0, v0, u1, v1, flip_x: false },
                double_sided,
            );
        }
    }
}

/// Draw the 16-voxel 3D Monarch Crown attached cleanly in Head-pivot local space (neck = y:0, top = y:8).
fn render_monarch_crown(r: &mut impl CharacterGeometry) {
    const GOLD: [u8; 4] = [245, 184, 27, 255];
    const RUBY: [u8; 4] = [223, 22, 56, 255];

    // Sit cleanly outside the 8.8x8.8x8.8 hat outer layer (+/-4.4, top y=8.4) so nothing clips or z-fights
    r.draw_solid_box(HEAD, 0.0, 7.95, 4.65, 9.7, 1.3, 0.4, GOLD);
    r.draw_solid_box(HEAD, 0.0, 7.95, -4.65, 9.7, 1.3, 0.4, GOLD);
    r.draw_solid_box(HEAD, -4.65, 7.95, 0.0, 0.4, 1.3, 8.9, GOLD);
    r.draw_solid_box(HEAD, 4.65, 7.95, 0.0, 0.4, 1.3, 8.9, GOLD);

    for (cx, cz) in [(-4.65, -4.65), (4.65, -4.65), (-4.65, 4.65), (4.65, 4.65)] {
        r.draw_solid_box(HEAD, cx, 8.95, cz, 0.8, 1.2, 0.8, GOLD);
    }

    r.draw_solid_box(HEAD, 0.0, 9.25, 4.65, 1.6, 1.9, 0.5, GOLD);
    r.draw_solid_box(HEAD, 0.0, 9.15, -4.65, 1.6, 1.7, 0.5, GOLD);
    r.draw_solid_box(HEAD, -4.65, 9.15, 0.0, 0.5, 1.7, 1.6, GOLD);
    r.draw_solid_box(HEAD, 4.65, 9.15, 0.0, 0.5, 1.7, 1.6, GOLD);

    r.draw_solid_box(HEAD, 0.0, 9.0, 4.75, 0.65, 0.65, 0.65, RUBY);
    r.draw_solid_box(HEAD, 0.0, 9.0, -4.75, 0.65, 0.65, 0.65, RUBY);
    r.draw_solid_box(HEAD, -4.75, 9.0, 0.0, 0.65, 0.65, 0.65, RUBY);
    r.draw_solid_box(HEAD, 4.75, 9.0, 0.0, 0.65, 0.65, 0.65, RUBY);
}

/// Detects 3px slim (Alex) arm layout when a 64x64 skin leaves the 2px Steve-only arm columns transparent.
pub fn detect_skin_is_slim(skin: &RgbaImage) -> bool {
    let (w, h) = skin.dimensions();
    if w < 64 || h < 64 {
        return false;
    }
    let has_right_arm = (20..32).any(|y| (40..54).any(|x| skin.get_pixel(x, y)[3] > 20));
    if !has_right_arm {
        return false;
    }
    let right_steve_empty = (20..32).all(|y| (54..56).all(|x| skin.get_pixel(x, y)[3] <= 20));
    let left_steve_empty = (52..64).all(|y| (46..48).all(|x| skin.get_pixel(x, y)[3] <= 20));
    right_steve_empty && left_steve_empty
}

#[derive(Clone, Copy, Default)]
pub struct CharacterPose {
    pub rot_y: f32,
    pub rot_z: f32,
    pub body_rot_x: f32,
    pub head_rot_x: f32,
    pub head_rot_y: f32,
    pub head_rot_z: f32,
    pub l_arm_x: f32,
    pub l_arm_z: f32,
    pub r_arm_x: f32,
    pub r_arm_z: f32,
    pub l_elbow: f32,
    pub r_elbow: f32,
    pub l_leg_x: f32,
    pub l_leg_z: f32,
    pub r_leg_x: f32,
    pub r_leg_z: f32,
    pub l_knee: f32,
    pub r_knee: f32,
    pub cape_rot_x: f32,
    pub crown_equipped: bool,
    pub dizzy_phase: Option<f32>,
    pub damage_flash: bool,
}

/// Renders the full articulated player (skin + outer layer + articulated elbows/knees + cape + crown).
#[allow(clippy::too_many_arguments)]
pub fn render_player_into(
    r: &mut SoftRasterizer,
    view_matrix: Mat4,
    skin: &RgbaImage,
    is_alex: bool,
    cape: Option<&RgbaImage>,
    pose: &CharacterPose,
) {
    r.tint = pose.tint();
    let slim = is_alex || detect_skin_is_slim(skin);
    r.transforms = pose.transforms(view_matrix, slim);
    draw_player(r, skin, slim, cape, pose);
    r.tint = [1.0, 1.0, 1.0];
}

impl CharacterPose {
    pub(crate) fn tint(&self) -> [f32; 3] {
        if self.damage_flash {
            [1.0, 0.34, 0.34]
        } else {
            [1.0; 3]
        }
    }

    pub(crate) fn transforms(&self, view: Mat4, slim: bool) -> Transforms {
        let mut joints = [Mat4::identity(); JOINT_COUNT];
        let root = view
            .mul(Mat4::translation(0.0, 16.0, 0.0))
            .mul(Mat4::rot_y(self.rot_y))
            .mul(Mat4::rot_z(self.rot_z))
            .mul(Mat4::translation(0.0, -16.0, 0.0));
        let body = root
            .mul(Mat4::translation(0.0, 12.0, 0.0))
            .mul(Mat4::rot_x(self.body_rot_x));
        let head = body
            .mul(Mat4::translation(0.0, 12.0, 0.0))
            .mul(Mat4::rot_y(self.head_rot_y))
            .mul(Mat4::rot_x(self.head_rot_x))
            .mul(Mat4::rot_z(self.head_rot_z));
        joints[BODY.0] = body;
        joints[HEAD.0] = head;
        joints[CAPE.0] = body
            .mul(Mat4::translation(0.0, 11.8, -2.6))
            .mul(Mat4::rot_x(self.cape_rot_x.clamp(0.10, 1.35)));
        if let Some(phase) = self.dizzy_phase {
            for (i, joint) in STARS.iter().enumerate() {
                let angle = phase + i as f32 * std::f32::consts::TAU / 3.0;
                joints[joint.0] = head.mul(Mat4::translation(angle.cos() * 4.0, 9.2, angle.sin() * 4.0));
            }
        }

        let arm_x = if slim { 5.5 } else { 6.0 };
        let shoulder = |x, z_angle, x_angle| {
            body.mul(Mat4::translation(x, 11.0, 0.0))
                .mul(Mat4::rot_z(z_angle))
                .mul(Mat4::rot_x(x_angle))
                .mul(Mat4::translation(0.0, 1.0, 0.0))
        };
        let hip = |x, z_angle, x_angle| {
            root.mul(Mat4::translation(x, 12.0, 0.0))
                .mul(Mat4::rot_z(z_angle))
                .mul(Mat4::rot_x(x_angle))
        };
        for ([top, middle, bottom], transform, bend) in [
            (LEFT_ARM, shoulder(arm_x, self.l_arm_z, self.l_arm_x), -self.l_elbow.abs()),
            (RIGHT_ARM, shoulder(-arm_x, self.r_arm_z, self.r_arm_x), -self.r_elbow.abs()),
            (LEFT_LEG, hip(2.0, self.l_leg_z, self.l_leg_x), self.l_knee.abs()),
            (RIGHT_LEG, hip(-2.0, self.r_leg_z, self.r_leg_x), self.r_knee.abs()),
        ] {
            let pivot = transform.mul(Mat4::translation(0.0, -6.0, 0.0));
            joints[top.0] = transform;
            joints[middle.0] = pivot.mul(Mat4::rot_x(bend * 0.5));
            joints[bottom.0] = pivot.mul(Mat4::rot_x(bend));
        }
        joints
    }
}

fn draw_player(
    r: &mut impl CharacterGeometry,
    skin: &RgbaImage,
    slim: bool,
    cape: Option<&RgbaImage>,
    pose: &CharacterPose,
) {
    let modern = skin.height() >= 64;
    let arm_w = if slim { 3.0 } else { 4.0 };

    // Torso (0..12 above hip)
    r.draw_mc_box(BODY, skin, 0.0, 6.0, 0.0, 8.0, 12.0, 4.0, 16.0, 16.0, 8.0, 12.0, 4.0, false);
    if modern {
        r.draw_mc_box(BODY, skin, 0.0, 6.0, 0.0, 8.5, 12.5, 4.5, 16.0, 32.0, 8.0, 12.0, 4.0, true);
    }

    // Head (neck at y=12 above hip)
    r.draw_mc_box(HEAD, skin, 0.0, 4.0, 0.0, 8.0, 8.0, 8.0, 0.0, 0.0, 8.0, 8.0, 8.0, false);
    r.draw_mc_box(HEAD, skin, 0.0, 4.0, 0.0, 8.8, 8.8, 8.8, 32.0, 0.0, 8.0, 8.0, 8.0, true);

    if pose.crown_equipped {
        render_monarch_crown(r);
    }

    if pose.dizzy_phase.is_some() {
        const STAR_YELLOW: [u8; 4] = [255, 234, 49, 255];
        for joint in STARS {
            r.draw_solid_box(joint, 0.0, 0.0, 0.0, 0.78, 0.78, 0.78, STAR_YELLOW);
        }
    }

    // Articulated Left Arm (viewer right, shoulder at +arm_cx, +12 above hip)
    let l_arm_u = if modern { 32.0 } else { 40.0 };
    let l_arm_v = if modern { 48.0 } else { 16.0 };
    r.draw_mc_skinned_limb(
        LEFT_ARM, skin, arm_w, 12.0, 4.0, l_arm_u, l_arm_v, arm_w, 12.0, 4.0, false,
    );
    if modern {
        r.draw_mc_skinned_limb(
            LEFT_ARM, skin, arm_w + 0.5, 12.4, 4.5, 48.0, 48.0, arm_w, 12.0, 4.0, true,
        );
    }

    // Articulated Right Arm
    r.draw_mc_skinned_limb(
        RIGHT_ARM, skin, arm_w, 12.0, 4.0, 40.0, 16.0, arm_w, 12.0, 4.0, false,
    );
    if modern {
        r.draw_mc_skinned_limb(
            RIGHT_ARM, skin, arm_w + 0.5, 12.4, 4.5, 40.0, 32.0, arm_w, 12.0, 4.0, true,
        );
    }

    // Articulated Left Leg (hip pivot at y=12 from ground)
    let l_leg_u = if modern { 16.0 } else { 0.0 };
    let l_leg_v = if modern { 48.0 } else { 16.0 };
    r.draw_mc_skinned_limb(
        LEFT_LEG, skin, 4.0, 12.0, 4.0, l_leg_u, l_leg_v, 4.0, 12.0, 4.0, false,
    );
    if modern {
        r.draw_mc_skinned_limb(
            LEFT_LEG, skin, 4.4, 12.4, 4.4, 0.0, 48.0, 4.0, 12.0, 4.0, true,
        );
    }

    // Articulated Right Leg
    r.draw_mc_skinned_limb(
        RIGHT_LEG, skin, 4.0, 12.0, 4.0, 0.0, 16.0, 4.0, 12.0, 4.0, false,
    );
    if modern {
        r.draw_mc_skinned_limb(
            RIGHT_LEG, skin, 4.4, 12.4, 4.4, 0.0, 32.0, 4.0, 12.0, 4.0, true,
        );
    }

    // Optional Cape (10x16x1 attached at back shoulders)
    if let Some(cape_img) = cape {
        r.draw_mc_box(
            CAPE, cape_img, 0.0, -8.0, -0.5, 10.0, 16.0, 1.0, 0.0, 0.0, 10.0, 16.0, 1.0, true,
        );
    }
}

// =========================================================================
// Roaming Physics Controller (1-to-1 port of master/src/utils/roamingCharacter.ts)
// =========================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoamState {
    Idle,
    Walking,
    Waving,
    Dragged,
    Falling,
    Unconscious,
    WakingUp,
    Rising,
}

#[derive(Debug, Clone)]
pub struct WorldPlatform {
    pub min_x: f32,
    pub max_x: f32,
    pub top_y: f32,
    pub is_ground_reaching: bool,
}

const CHAR_HALF_W: f32 = 4.2;
const GRAVITY: f32 = 78.0;

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

#[inline]
fn wrap_angle_diff(target: f32, current: f32) -> f32 {
    let mut d = target - current;
    while d < -std::f32::consts::PI {
        d += std::f32::consts::TAU;
    }
    while d > std::f32::consts::PI {
        d -= std::f32::consts::TAU;
    }
    d
}

pub struct StageCharacter {
    pub skin: Arc<RgbaImage>,
    pub is_alex: bool,
    pub cape: Option<Arc<RgbaImage>>,
    pub pose: CharacterPose,
    pub ras: SoftRasterizer,

    // World coordinates: x=0 is horizontal center; y is FEET Y (+Y is up).
    pub cur_x: f32,
    pub cur_y: f32,
    pub target_x: f32,
    pub vel_x: f32,
    pub vel_y: f32,
    pub target_rot_y: f32,

    pub min_x: f32,
    pub max_x: f32,
    pub floor_y: f32,
    pub platforms: Vec<WorldPlatform>,

    pub state: RoamState,
    state_timer: f32,
    walk_cycle: f32,
    wave_cycle: f32,
    drag_cycle: f32,
    fall_cycle: f32,
    unconscious_timer: f32,
    wake_timer: f32,
    landing_timer: f32,
    landing_duration: f32,
    landing_impact: f32,

    pub is_punched: bool,
    pub has_hit_wall: bool,
    flash_timer: f32,

    pub is_dragging: bool,
    target_drag_x: f32,
    target_drag_y: f32,
    drag_offset_x: f32,
    drag_offset_y: f32,
    max_drag_y: f32,
    drag_vel_x: f32,
    drag_vel_y: f32,

    rising_start_x: f32,
    rising_start_y: f32,
    rising_target_x: f32,
    rising_target_y: f32,
    rising_timer: f32,

    pub cursor_world_x: Option<f32>,
    pub cursor_world_y: Option<f32>,
    pub surface_y: f32,
    rng_seed: u64,
    accum: f32,
}

impl StageCharacter {
    pub const SPRITE_W: u32 = 260;
    pub const SPRITE_H: u32 = 350;
    pub(crate) const SPRITE_FOV: f32 = 38.0;
    pub const FEET_OFFSET_FROM_BOTTOM_PX: f32 = 38.0;

    pub fn new(skin: RgbaImage, is_alex: bool, cape: Option<RgbaImage>, crown_equipped: bool) -> Self {
        let mut s = Self {
            skin: Arc::new(skin),
            is_alex,
            cape: cape.map(Arc::new),
            pose: CharacterPose {
                crown_equipped,
                l_elbow: 0.14,
                r_elbow: 0.14,
                l_knee: 0.04,
                r_knee: 0.04,
                cape_rot_x: 0.18,
                ..Default::default()
            },
            ras: SoftRasterizer::new(0, 0, Self::SPRITE_FOV),
            cur_x: 0.0,
            cur_y: -16.0,
            target_x: 0.0,
            vel_x: 0.0,
            vel_y: 0.0,
            target_rot_y: 0.0,
            min_x: -54.0,
            max_x: 54.0,
            floor_y: -36.0,
            platforms: Vec::new(),
            state: RoamState::Idle,
            state_timer: 2.2,
            walk_cycle: 0.0,
            wave_cycle: 0.0,
            drag_cycle: 0.0,
            fall_cycle: 0.0,
            unconscious_timer: 0.0,
            wake_timer: 0.0,
            landing_timer: 0.0,
            landing_duration: 0.35,
            landing_impact: 0.0,
            is_punched: false,
            has_hit_wall: false,
            flash_timer: 0.0,
            is_dragging: false,
            target_drag_x: 0.0,
            target_drag_y: 0.0,
            drag_offset_x: 0.0,
            drag_offset_y: 0.0,
            max_drag_y: 16.0,
            drag_vel_x: 0.0,
            drag_vel_y: 0.0,
            rising_start_x: 0.0,
            rising_start_y: 0.0,
            rising_target_x: 0.0,
            rising_target_y: 0.0,
            rising_timer: 0.0,
            cursor_world_x: None,
            cursor_world_y: None,
            surface_y: -26.0,
            rng_seed: 0x9E37_79B9_7F4A_7C15,
            accum: 0.0,
        };
        s.update_window_bounds(1140.0, 730.0, "center");
        if let Some(dock) = s.platforms.first() {
            s.cur_x = (dock.min_x + dock.max_x) * 0.5;
            s.cur_y = dock.top_y;
            s.surface_y = dock.top_y;
        }
        s
    }

    fn rand01(&mut self) -> f32 {
        self.rng_seed = self
            .rng_seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((self.rng_seed >> 40) as f32) / 16_777_216.0
    }

    /// Computes exact px-per-world-unit scale from launcher window size.
    #[inline]
    pub fn px_per_unit(win_h: f32) -> f32 {
        (win_h.max(400.0) / 730.0).clamp(0.75, 1.65) * 8.6
    }

    #[inline]
    pub fn screen_to_world(&self, sx: f32, sy: f32, win_w: f32, win_h: f32) -> (f32, f32) {
        let ppu = Self::px_per_unit(win_h);
        ((sx - win_w * 0.5) / ppu, (win_h * 0.5 - sy) / ppu)
    }

    #[inline]
    pub fn world_to_screen(&self, wx: f32, wy: f32, win_w: f32, win_h: f32) -> (f32, f32) {
        let ppu = Self::px_per_unit(win_h);
        (win_w * 0.5 + wx * ppu, win_h * 0.5 - wy * ppu)
    }

    pub fn update_window_bounds(&mut self, win_w: f32, win_h: f32, dock_align: &str) {
        let ppu = Self::px_per_unit(win_h);
        let half_w = (win_w * 0.5) / ppu;
        self.min_x = -half_w + 5.5;
        self.max_x = half_w - 5.5;
        self.floor_y = (win_h * 0.5 - (win_h - 14.0)) / ppu;
        self.max_drag_y = ((win_h * 0.5) / ppu - 34.0).max(8.0);

        let dock_w = if dock_align == "space-between" {
            760.0_f32.min(win_w - 56.0)
        } else {
            560.0_f32.min(win_w - 56.0)
        };
        let dock_left_px = match dock_align {
            "left" => 28.0,
            "right" => win_w - dock_w - 28.0,
            _ => (win_w - dock_w) * 0.5,
        };
        let dock_top_px = win_h - 104.0;
        let d_min_x = (dock_left_px - win_w * 0.5) / ppu;
        let d_max_x = (dock_left_px + dock_w - win_w * 0.5) / ppu;
        let d_top_y = (win_h * 0.5 - dock_top_px) / ppu;

        self.platforms.clear();
        self.platforms.push(WorldPlatform {
            min_x: d_min_x - 1.0,
            max_x: d_max_x + 1.0,
            top_y: d_top_y,
            is_ground_reaching: true,
        });

        if !self.is_dragging && self.state != RoamState::Rising {
            self.surface_y = self.find_surface_under(self.cur_x, self.cur_y);
            if (self.cur_y - self.surface_y).abs() < 3.0 && matches!(self.state, RoamState::Idle | RoamState::Walking) {
                self.cur_y = self.surface_y;
            }
        }
    }

    fn find_surface_under(&self, x: f32, y: f32) -> f32 {
        let mut best = self.floor_y;
        for p in &self.platforms {
            if x >= p.min_x - 1.0 && x <= p.max_x + 1.0 && (p.is_ground_reaching || y >= p.top_y - 2.5) {
                best = best.max(p.top_y);
            }
        }
        best
    }

    pub fn is_pointer_over(&self, wx: f32, wy: f32) -> bool {
        (wx - self.cur_x).abs() <= 6.2 && wy >= self.cur_y - 1.5 && wy <= self.cur_y + 33.5
    }

    pub fn start_drag(&mut self, wx: f32, wy: f32) {
        self.is_dragging = true;
        self.state = RoamState::Dragged;
        self.vel_x = 0.0;
        self.vel_y = 0.0;
        self.is_punched = false;
        self.has_hit_wall = false;
        self.drag_offset_x = self.cur_x - wx;
        self.drag_offset_y = self.cur_y - wy;
        self.target_drag_x = self.cur_x;
        self.target_drag_y = self.cur_y;
        self.drag_vel_x = 0.0;
        self.drag_vel_y = 0.0;
        self.drag_cycle = 0.0;
        self.pose.dizzy_phase = None;
    }

    pub fn update_drag(&mut self, wx: f32, wy: f32) {
        if !self.is_dragging {
            return;
        }
        self.target_drag_x = (wx + self.drag_offset_x).clamp(self.min_x - 3.0, self.max_x + 3.0);
        self.target_drag_y = (wy + self.drag_offset_y).clamp(self.floor_y, self.max_drag_y);
    }

    pub fn end_drag(&mut self) {
        if !self.is_dragging {
            return;
        }
        self.is_dragging = false;
        if let Some(dock) = self.platforms.first().cloned() {
            if self.cur_x >= dock.min_x && self.cur_x <= dock.max_x && self.cur_y < dock.top_y - 0.5 {
                self.state = RoamState::Rising;
                self.rising_start_x = self.cur_x;
                self.rising_start_y = self.cur_y;
                self.rising_target_x = self.cur_x.clamp(dock.min_x + 3.0, dock.max_x - 3.0);
                self.rising_target_y = dock.top_y;
                self.rising_timer = 0.0;
                return;
            }
        }
        self.vel_x = (self.drag_vel_x * 0.75).clamp(-45.0, 45.0);
        self.vel_y = (self.drag_vel_y * 0.75).clamp(-40.0, 40.0);
        self.state = RoamState::Falling;
        self.fall_cycle = 0.0;
    }

    pub fn punch(&mut self, from_wx: f32) {
        self.is_dragging = false;
        self.flash_timer = 0.22;
        self.pose.damage_flash = true;
        let dx = self.cur_x - from_wx;
        let dir = if dx.abs() > 0.4 {
            dx.signum()
        } else if self.rand01() > 0.5 {
            1.0
        } else {
            -1.0
        };
        let rx = self.rand01();
        let ry = self.rand01();
        self.vel_x = dir * (38.0 + rx * 12.0);
        self.vel_y = 24.0 + ry * 8.0;
        self.target_rot_y = if dir > 0.0 { -1.1 } else { 1.1 };
        self.is_punched = true;
        self.has_hit_wall = false;
        self.state = RoamState::Falling;
        self.fall_cycle = 0.0;
    }

    pub fn update(&mut self, dt_raw: f32) {
        let clamped_dt = dt_raw.clamp(0.0, 0.1);
        // Cap accumulator to 0.15s (matching master) so low-FPS intervals never build simulation debt
        self.accum = (self.accum + clamped_dt).min(0.15);
        const FIXED: f32 = 1.0 / 60.0;
        let mut steps = 0;
        while self.accum >= FIXED && steps < 8 {
            self.step(FIXED);
            self.accum -= FIXED;
            steps += 1;
        }
    }

    fn step(&mut self, dt: f32) {
        if self.flash_timer > 0.0 {
            self.flash_timer -= dt;
            if self.flash_timer <= 0.0 {
                self.pose.damage_flash = false;
            }
        }

        match self.state {
            RoamState::Idle => self.step_idle(dt),
            RoamState::Walking => self.step_walking(dt),
            RoamState::Waving => self.step_waving(dt),
            RoamState::Dragged => self.step_dragged(dt),
            RoamState::Falling => self.step_falling(dt),
            RoamState::Unconscious => self.step_unconscious(dt),
            RoamState::WakingUp => self.step_waking_up(dt),
            RoamState::Rising => self.step_rising(dt),
        }

        self.surface_y = self.find_surface_under(self.cur_x, self.cur_y);
    }

    fn step_idle(&mut self, dt: f32) {
        self.state_timer -= dt;
        self.walk_cycle += dt * 2.0;

        let surf = self.find_surface_under(self.cur_x, self.cur_y);
        if self.cur_y > surf + 1.5 && self.landing_timer <= 0.0 {
            self.state = RoamState::Falling;
            return;
        }

        let mut squash = 0.0;
        let mut target_knees = 0.04;
        if self.landing_timer > 0.0 {
            self.landing_timer -= dt;
            let p = 1.0 - (self.landing_timer / self.landing_duration).max(0.0);
            let sq = (p * std::f32::consts::PI).sin() * (0.35 * self.landing_impact);
            target_knees = 0.04 + sq;
            squash = -sq * 1.4;
        }

        self.cur_y = surf + squash * 0.5;
        let blend = (dt * 10.0).min(1.0);
        self.pose.rot_y += wrap_angle_diff(0.0, self.pose.rot_y) * (dt * 4.0).min(1.0);
        self.pose.rot_z = lerp(self.pose.rot_z, 0.0, (dt * 8.0).min(1.0));
        self.pose.body_rot_x = lerp(self.pose.body_rot_x, 0.0, blend);

        let breath = self.walk_cycle.sin() * 0.035;
        self.pose.l_arm_x = lerp(self.pose.l_arm_x, breath, blend);
        self.pose.l_arm_z = lerp(self.pose.l_arm_z, 0.08 + breath * 0.3, blend);
        self.pose.r_arm_x = lerp(self.pose.r_arm_x, -breath, blend);
        self.pose.r_arm_z = lerp(self.pose.r_arm_z, -0.08 - breath * 0.3, blend);
        self.pose.l_elbow = lerp(self.pose.l_elbow, 0.14, blend);
        self.pose.r_elbow = lerp(self.pose.r_elbow, 0.14, blend);

        let sway = (self.walk_cycle * 0.7).sin() * 0.008;
        self.pose.l_leg_x = lerp(self.pose.l_leg_x, 0.02 + sway, blend);
        self.pose.r_leg_x = lerp(self.pose.r_leg_x, -0.02 - sway, blend);
        self.pose.l_leg_z = lerp(self.pose.l_leg_z, 0.018, blend);
        self.pose.r_leg_z = lerp(self.pose.r_leg_z, -0.018, blend);
        self.pose.l_knee = lerp(self.pose.l_knee, target_knees, blend);
        self.pose.r_knee = lerp(self.pose.r_knee, target_knees, blend);
        self.pose.cape_rot_x = lerp(self.pose.cape_rot_x, 0.16 + breath * 0.4, blend);

        // Subtle head look toward user pointer
        let (hy, hx) = if let (Some(cx), Some(cy)) = (self.cursor_world_x, self.cursor_world_y) {
            let dy = (cy - (self.cur_y + 26.0)) * 0.018;
            let dx = (cx - self.cur_x) * 0.022;
            (dx.clamp(-0.55, 0.55), dy.clamp(-0.32, 0.32))
        } else {
            (0.0, 0.0)
        };
        self.pose.head_rot_y = lerp(self.pose.head_rot_y, hy, blend);
        self.pose.head_rot_x = lerp(self.pose.head_rot_x, hx, blend);
        self.pose.head_rot_z = lerp(self.pose.head_rot_z, 0.0, blend);

        if self.state_timer <= 0.0 {
            if let Some(dock) = self.platforms.first().cloned() {
                let on_dock_now = (self.cur_y - dock.top_y).abs() < 1.5
                    && self.cur_x >= dock.min_x
                    && self.cur_x <= dock.max_x;
                if !on_dock_now {
                    let dl = (self.cur_x - (dock.min_x - CHAR_HALF_W)).abs();
                    let dr = (self.cur_x - (dock.max_x + CHAR_HALF_W)).abs();
                    if (dl < 14.0 || dr < 14.0) && self.rand01() < 0.32 {
                        let from_left = self.cur_x < (dock.min_x + dock.max_x) * 0.5;
                        self.state = RoamState::Falling;
                        self.vel_y = 46.0;
                        self.vel_x = if from_left { 16.0 } else { -16.0 };
                        self.pose.rot_y = if from_left {
                            std::f32::consts::FRAC_PI_2
                        } else {
                            -std::f32::consts::FRAC_PI_2
                        };
                        return;
                    }
                }
            }
            if self.rand01() < 0.22 {
                self.state = RoamState::Waving;
                self.wave_cycle = 0.0;
                self.state_timer = 2.2;
            } else {
                self.pick_random_target();
            }
        }
    }

    fn pick_random_target(&mut self) {
        let r = self.rand01();
        if let Some(dock) = self.platforms.first().cloned() {
            let on_dock_now = (self.cur_y - dock.top_y).abs() < 1.5
                && self.cur_x >= dock.min_x
                && self.cur_x <= dock.max_x;
            if on_dock_now && r < 0.72 {
                let t = dock.min_x + 4.0 + self.rand01() * ((dock.max_x - dock.min_x - 8.0).max(4.0));
                self.target_x = t;
            } else if on_dock_now {
                // Walk off dock edge gracefully
                self.target_x = if self.rand01() < 0.5 {
                    dock.min_x - 6.0
                } else {
                    dock.max_x + 6.0
                };
            } else {
                self.target_x = self.min_x + r * (self.max_x - self.min_x);
            }
        } else {
            self.target_x = self.min_x + r * (self.max_x - self.min_x);
        }
        self.state = RoamState::Walking;
        self.state_timer = 3.0 + self.rand01() * 3.5;
    }

    fn step_walking(&mut self, dt: f32) {
        let surf = self.find_surface_under(self.cur_x, self.cur_y);
        if self.cur_y > surf + 1.5 {
            self.state = RoamState::Falling;
            self.vel_y = -2.0;
            self.vel_x = if self.target_x > self.cur_x { 6.0 } else { -6.0 };
            return;
        }
        self.cur_y = surf;

        let dx = self.target_x - self.cur_x;
        if dx.abs() < 0.8 {
            self.state = RoamState::Idle;
            self.state_timer = 2.0 + self.rand01() * 3.0;
            return;
        }

        let dir = dx.signum();
        self.target_rot_y = if dir > 0.0 { 1.15 } else { -1.15 };
        self.pose.rot_y += wrap_angle_diff(self.target_rot_y, self.pose.rot_y) * (dt * 8.0).min(1.0);

        let step_dx = dir * 14.0 * dt;
        let mut next_x = (self.cur_x + step_dx).clamp(self.min_x, self.max_x);
        let mut hit = false;

        for p in &self.platforms {
            if self.cur_y < p.top_y - 0.5 {
                let lb = p.min_x - CHAR_HALF_W;
                let rb = p.max_x + CHAR_HALF_W;
                if step_dx > 0.0 && self.cur_x <= lb + 0.2 && next_x > lb {
                    next_x = lb;
                    hit = true;
                } else if step_dx < 0.0 && self.cur_x >= rb - 0.2 && next_x < rb {
                    next_x = rb;
                    hit = true;
                }
            }
        }
        self.cur_x = next_x;
        if hit {
            self.state = RoamState::Idle;
            self.state_timer = 1.4 + self.rand01() * 1.6;
            return;
        }

        self.walk_cycle += dt * 8.0;
        let swing = self.walk_cycle.sin() * 0.58;
        let cos_s = self.walk_cycle.cos();
        self.pose.l_arm_x = -swing * 0.85;
        self.pose.r_arm_x = swing * 0.85;
        self.pose.l_arm_z = 0.08;
        self.pose.r_arm_z = -0.08;
        self.pose.l_elbow = 0.14 + ((-swing).max(0.0)) * 0.25;
        self.pose.r_elbow = 0.14 + (swing.max(0.0)) * 0.25;
        self.pose.l_leg_x = swing * 0.9;
        self.pose.r_leg_x = -swing * 0.9;
        self.pose.l_knee = 0.04 + cos_s.max(0.0) * 0.4;
        self.pose.r_knee = 0.04 + (-cos_s).max(0.0) * 0.4;
        self.pose.body_rot_x = 0.05;
        self.pose.head_rot_y = lerp(self.pose.head_rot_y, 0.0, dt * 8.0);
        self.pose.head_rot_x = lerp(self.pose.head_rot_x, 0.0, dt * 8.0);
        self.pose.cape_rot_x = lerp(self.pose.cape_rot_x, 0.44 + cos_s.abs() * 0.12, dt * 8.0);
    }

    fn step_waving(&mut self, dt: f32) {
        self.state_timer -= dt;
        self.wave_cycle += dt * 7.5;
        let blend = (dt * 12.0).min(1.0);
        self.pose.rot_y += wrap_angle_diff(0.0, self.pose.rot_y) * (dt * 6.0).min(1.0);
        self.pose.r_arm_z = lerp(self.pose.r_arm_z, -2.55 + self.wave_cycle.sin() * 0.45, blend);
        self.pose.r_arm_x = lerp(self.pose.r_arm_x, 0.0, blend);
        self.pose.r_elbow = lerp(self.pose.r_elbow, 0.35, blend);
        self.pose.l_arm_z = lerp(self.pose.l_arm_z, 0.12, blend);
        self.pose.head_rot_z = lerp(self.pose.head_rot_z, -0.08, blend);

        if self.state_timer <= 0.0 {
            self.state = RoamState::Idle;
            self.state_timer = 2.0 + self.rand01() * 2.5;
        }
    }

    fn step_dragged(&mut self, dt: f32) {
        self.drag_cycle += dt * 4.5;
        let follow = (dt * 22.0).min(1.0);
        let nx = self.cur_x + (self.target_drag_x - self.cur_x) * follow;
        let ny = self.cur_y + (self.target_drag_y - self.cur_y) * follow;
        let vx = (nx - self.cur_x) / dt.max(0.001);
        let vy = (ny - self.cur_y) / dt.max(0.001);
        self.cur_x = nx;
        self.cur_y = ny;

        let vf = (dt * 10.0).min(1.0);
        self.drag_vel_x = lerp(self.drag_vel_x, vx, vf);
        self.drag_vel_y = lerp(self.drag_vel_y, vy, vf);

        let cvx = self.drag_vel_x.clamp(-30.0, 30.0);
        let cvy = self.drag_vel_y.clamp(-30.0, 30.0);
        let blend = (dt * 14.0).min(1.0);
        self.pose.rot_z = lerp(self.pose.rot_z, (-cvx * 0.008).clamp(-0.22, 0.22), blend);
        self.pose.rot_y += wrap_angle_diff(0.0, self.pose.rot_y) * (dt * 10.0).min(1.0);

        let sway = self.drag_cycle.sin() * 0.12;
        self.pose.l_arm_x = lerp(self.pose.l_arm_x, -cvy * 0.012 + sway, blend);
        self.pose.r_arm_x = lerp(self.pose.r_arm_x, -cvy * 0.012 - sway, blend);
        self.pose.l_arm_z = lerp(self.pose.l_arm_z, 0.24 + cvx.abs() * 0.005, blend);
        self.pose.r_arm_z = lerp(self.pose.r_arm_z, -0.24 - cvx.abs() * 0.005, blend);
        self.pose.l_leg_x = lerp(self.pose.l_leg_x, -cvy * 0.01 + sway * 0.8, blend);
        self.pose.r_leg_x = lerp(self.pose.r_leg_x, -cvy * 0.01 - sway * 0.8, blend);
        self.pose.l_elbow = lerp(self.pose.l_elbow, 0.2 + cvy.abs() * 0.004, blend);
        self.pose.r_elbow = lerp(self.pose.r_elbow, 0.2 + cvy.abs() * 0.004, blend);
        self.pose.l_knee = lerp(self.pose.l_knee, 0.16 + cvy.abs() * 0.004, blend);
        self.pose.r_knee = lerp(self.pose.r_knee, 0.16 + cvy.abs() * 0.004, blend);
        self.pose.cape_rot_x = lerp(
            self.pose.cape_rot_x,
            (0.35 - cvy * 0.01).clamp(0.10, 1.35),
            blend,
        );
    }

    fn step_falling(&mut self, dt: f32) {
        self.fall_cycle += dt * 3.5;
        self.vel_y -= GRAVITY * dt;
        self.cur_y += self.vel_y * dt;
        let prev_x = self.cur_x;
        self.cur_x += self.vel_x * dt;
        self.vel_x *= 0.94_f32.powf(dt * 60.0);

        if self.cur_x <= self.min_x {
            self.cur_x = self.min_x;
            if self.is_punched || self.vel_x.abs() > 13.0 {
                self.flash_timer = 0.22;
                self.pose.damage_flash = true;
                self.has_hit_wall = true;
                self.vel_x = 7.0;
            } else {
                self.vel_x = 0.0;
            }
        } else if self.cur_x >= self.max_x {
            self.cur_x = self.max_x;
            if self.is_punched || self.vel_x.abs() > 13.0 {
                self.flash_timer = 0.22;
                self.pose.damage_flash = true;
                self.has_hit_wall = true;
                self.vel_x = -7.0;
            } else {
                self.vel_x = 0.0;
            }
        }

        for p in &self.platforms {
            if self.cur_y < p.top_y - 0.5 {
                let lb = p.min_x - CHAR_HALF_W;
                let rb = p.max_x + CHAR_HALF_W;
                if prev_x <= lb + 0.2 && self.cur_x > lb {
                    self.cur_x = lb;
                    if self.vel_x.abs() > 10.0 {
                        self.flash_timer = 0.22;
                        self.pose.damage_flash = true;
                        self.has_hit_wall = true;
                    }
                    self.vel_x = -self.vel_x.abs() * 0.35;
                } else if prev_x >= rb - 0.2 && self.cur_x < rb {
                    self.cur_x = rb;
                    if self.vel_x.abs() > 10.0 {
                        self.flash_timer = 0.22;
                        self.pose.damage_flash = true;
                        self.has_hit_wall = true;
                    }
                    self.vel_x = self.vel_x.abs() * 0.35;
                }
            }
        }

        let surf = self.find_surface_under(self.cur_x, self.cur_y);
        if self.cur_y <= surf {
            let impact = self.vel_y.abs();
            self.cur_y = surf;
            self.vel_y = 0.0;
            self.vel_x = 0.0;
            if self.has_hit_wall || (self.is_punched && impact > 20.0) {
                self.is_punched = false;
                self.has_hit_wall = false;
                self.state = RoamState::Unconscious;
                self.unconscious_timer = 3.2;
                self.pose.dizzy_phase = Some(0.0);
                return;
            }
            self.is_punched = false;
            self.state = RoamState::Idle;
            self.state_timer = 2.0 + self.rand01() * 2.5;
            if impact > 12.0 {
                self.landing_impact = (impact / 55.0).min(1.0);
                self.landing_duration = 0.35;
                self.landing_timer = 0.35;
            }
            return;
        }

        let blend = (dt * 10.0).min(1.0);
        let speed_norm = (self.vel_y.abs() / 40.0).min(1.0);
        let fl = self.fall_cycle.sin() * 0.14;
        self.pose.l_arm_z = lerp(self.pose.l_arm_z, 0.36 + speed_norm * 0.3, blend);
        self.pose.r_arm_z = lerp(self.pose.r_arm_z, -0.36 - speed_norm * 0.3, blend);
        self.pose.l_arm_x = lerp(self.pose.l_arm_x, fl, blend);
        self.pose.r_arm_x = lerp(self.pose.r_arm_x, -fl, blend);
        self.pose.l_leg_x = lerp(self.pose.l_leg_x, speed_norm * 0.2 + fl, blend);
        self.pose.r_leg_x = lerp(self.pose.r_leg_x, speed_norm * 0.2 - fl, blend);
        self.pose.l_elbow = lerp(self.pose.l_elbow, 0.22 + speed_norm * 0.3, blend);
        self.pose.r_elbow = lerp(self.pose.r_elbow, 0.22 + speed_norm * 0.3, blend);
        self.pose.l_knee = lerp(self.pose.l_knee, 0.18 + speed_norm * 0.2, blend);
        self.pose.r_knee = lerp(self.pose.r_knee, 0.18 + speed_norm * 0.2, blend);
        self.pose.rot_z = lerp(self.pose.rot_z, (-self.vel_x * 0.006).clamp(-0.2, 0.2), blend);
        self.pose.cape_rot_x = lerp(self.pose.cape_rot_x, 0.85 + speed_norm * 0.4, blend);
    }

    fn step_unconscious(&mut self, dt: f32) {
        self.unconscious_timer -= dt;
        let surf = self.find_surface_under(self.cur_x, self.cur_y);
        self.cur_y = surf - 8.5;
        self.pose.rot_z = 0.0;
        self.pose.rot_y += wrap_angle_diff(0.0, self.pose.rot_y) * (dt * 6.0).min(1.0);
        self.pose.l_leg_x = -std::f32::consts::FRAC_PI_2;
        self.pose.r_leg_x = -std::f32::consts::FRAC_PI_2;
        self.pose.l_leg_z = 0.08;
        self.pose.r_leg_z = -0.08;
        self.pose.l_knee = 0.2;
        self.pose.r_knee = 0.2;
        self.pose.body_rot_x = 0.25;
        self.pose.head_rot_x = -0.45;
        self.pose.head_rot_z = 0.12;
        self.pose.l_arm_z = 0.35;
        self.pose.r_arm_z = -0.35;

        let p = self.pose.dizzy_phase.unwrap_or(0.0) + dt * 4.5;
        self.pose.dizzy_phase = Some(p);

        if self.unconscious_timer <= 0.0 {
            self.pose.dizzy_phase = None;
            self.state = RoamState::WakingUp;
            self.wake_timer = 0.45;
        }
    }

    fn step_waking_up(&mut self, dt: f32) {
        self.wake_timer -= dt;
        let surf = self.find_surface_under(self.cur_x, self.cur_y);
        let prog = 1.0 - (self.wake_timer / 0.45).clamp(0.0, 1.0);
        self.cur_y = lerp(surf - 8.5, surf, prog);
        self.pose.body_rot_x = lerp(0.25, 0.0, prog);
        self.pose.l_leg_x = lerp(-std::f32::consts::FRAC_PI_2, 0.0, prog);
        self.pose.r_leg_x = lerp(-std::f32::consts::FRAC_PI_2, 0.0, prog);
        self.pose.head_rot_x = lerp(-0.45, 0.0, prog);
        self.pose.head_rot_z = lerp(0.12, 0.0, prog);
        if self.wake_timer <= 0.0 {
            self.cur_y = surf;
            self.state = RoamState::Idle;
            self.state_timer = 2.0 + self.rand01() * 2.0;
        }
    }

    fn step_rising(&mut self, dt: f32) {
        self.rising_timer += dt;
        let prog = (self.rising_timer / 0.55).min(1.0);
        let ease = 0.5 * (1.0 - (prog * std::f32::consts::PI).cos());
        self.cur_x = lerp(self.rising_start_x, self.rising_target_x, ease);
        self.cur_y = lerp(self.rising_start_y, self.rising_target_y, ease);
        self.pose.rot_y += wrap_angle_diff(0.0, self.pose.rot_y) * (dt * 6.0).min(1.0);
        self.pose.rot_z = lerp(self.pose.rot_z, 0.0, (dt * 8.0).min(1.0));
        if prog >= 1.0 {
            self.cur_x = self.rising_target_x;
            self.cur_y = self.rising_target_y;
            self.state = RoamState::Idle;
            self.state_timer = 2.2;
            self.landing_timer = 0.25;
            self.landing_duration = 0.25;
            self.landing_impact = 0.35;
        }
    }

    /// Renders tight sprite buffer anchored to character feet.
    pub fn render_sprite(&mut self) -> &[u8] {
        self.ras.resize_clear(Self::SPRITE_W, Self::SPRITE_H);
        render_player_into(
            &mut self.ras,
            Self::sprite_view(),
            &self.skin,
            self.is_alex,
            self.cape.as_deref(),
            &self.pose,
        );
        &self.ras.color
    }

    pub(crate) fn draw_sprite(&self, geometry: &mut impl CharacterGeometry, slim: bool) {
        draw_player(
            geometry,
            &self.skin,
            slim,
            self.cape.as_deref(),
            &self.pose,
        );
    }

    pub(crate) fn sprite_view() -> Mat4 {
        // Leave room above the head for the crown and raised arms.
        Mat4::translation(0.0, -17.0, -63.0)
    }
}

// =========================================================================
// Store 3D Previews (Cape Snapshot, Rotating Crown, Static Wardrobe Viewer)
// =========================================================================

/// Detects whether a cape PNG has Bedrock artwork on Face 1 `(1,1,10,16)` vs Java on Face 2 `(12,1,10,16)`.
pub fn detect_cape_is_bedrock(cape: &RgbaImage) -> bool {
    let mut f1 = HashSet::new();
    let mut f2 = HashSet::new();
    let (w, h) = cape.dimensions();
    for y in 1..17.min(h) {
        for x in 1..11.min(w) {
            let p = cape.get_pixel(x, y);
            if p[3] > 10 {
                f1.insert((p[0], p[1], p[2]));
            }
        }
        for x in 12..22.min(w) {
            let p = cape.get_pixel(x, y);
            if p[3] > 10 {
                f2.insert((p[0], p[1], p[2]));
            }
        }
    }
    f1.len() > f2.len()
}

pub fn render_cape_3d_preview(
    cape: &RgbaImage,
    w: u32,
    h: u32,
    rot_y_offset: f32,
    rot_x_offset: f32,
) -> RgbaImage {
    let mut ras = SoftRasterizer::new(w, h, 30.0);
    let base_y = if detect_cape_is_bedrock(cape) {
        -0.38
    } else {
        std::f32::consts::PI - 0.38
    };
    let view_xf = Mat4::translation(0.0, 0.0, -33.0)
        .mul(Mat4::rot_x(0.12 + rot_x_offset))
        .mul(Mat4::rot_y(base_y + rot_y_offset));
    ras.transforms[CAPE.0] = view_xf;
    ras.draw_mc_box(
        CAPE, cape, 0.0, 0.0, 0.0, 10.0, 16.0, 1.0, 0.0, 0.0, 10.0, 16.0, 1.0, true,
    );
    RgbaImage::from_raw(w, h, ras.color).unwrap_or_else(|| RgbaImage::new(w, h))
}

/// Renders the rotating Monarch Crown into an existing `SoftRasterizer` buffer without heap churn.
pub fn render_crown_3d_preview_into<'a>(
    ras: &'a mut SoftRasterizer,
    time_secs: f32,
    yaw_offset: f32,
    pitch_offset: f32,
) -> &'a [u8] {
    ras.resize_clear(ras.width, ras.height);
    let bob_y = (time_secs * 2.0).sin() * 0.4;
    let view_xf = Mat4::translation(0.0, -7.8 + bob_y, -24.0)
        .mul(Mat4::rot_x(0.38 + pitch_offset))
        .mul(Mat4::rot_y(time_secs * 0.9 + yaw_offset));
    ras.transforms[HEAD.0] = view_xf;
    render_monarch_crown(ras);
    &ras.color
}

/// Renders the static 3D Wardrobe player into an existing `SoftRasterizer` buffer without cloning.
pub fn render_wardrobe_3d_preview_into<'a>(
    ras: &'a mut SoftRasterizer,
    skin: &RgbaImage,
    is_alex: bool,
    cape: Option<&RgbaImage>,
    crown_equipped: bool,
    focus_zone: &str,
) -> &'a [u8] {
    ras.resize_clear(ras.width, ras.height);
    let (cam_y, cam_z, extra_rot_y) = match focus_zone {
        "head" => (-27.0, -28.0, 0.15),
        "back" => (-15.5, -48.0, std::f32::consts::PI + 0.22),
        _ => (-15.8, -50.0, 0.22),
    };
    let pose = CharacterPose {
        rot_y: extra_rot_y,
        r_arm_x: 0.04,
        l_arm_x: -0.04,
        l_elbow: 0.12,
        r_elbow: 0.12,
        l_knee: 0.04,
        r_knee: 0.04,
        cape_rot_x: 0.14,
        crown_equipped,
        ..Default::default()
    };
    let view_xf = Mat4::translation(0.0, cam_y, cam_z);
    render_player_into(ras, view_xf, skin, is_alex, cape, &pose);
    &ras.color
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_slim_vs_steve_skins() {
        let aprogg = image::load_from_memory(include_bytes!("../assets/skins/aprogg.png"))
            .unwrap()
            .to_rgba8();
        let steve = image::load_from_memory(include_bytes!("../assets/skins/steve.png"))
            .unwrap()
            .to_rgba8();
        assert!(detect_skin_is_slim(&aprogg));
        assert!(!detect_skin_is_slim(&steve));
    }

    #[test]
    fn renders_unclipped_crown_and_head_and_preserves_timestep() {
        let aprogg = image::load_from_memory(include_bytes!("../assets/skins/aprogg.png"))
            .unwrap()
            .to_rgba8();
        let mut ch = StageCharacter::new(aprogg, false, None, true);

        // Simulate several idle ticks at 24 FPS and verify no backlog accumulates
        for _ in 0..10 {
            ch.update(1.0 / 24.0);
        }
        assert!(ch.accum < 1.0 / 60.0 + 1e-4, "accum={}", ch.accum);

        let raw = ch.render_sprite();
        let w = StageCharacter::SPRITE_W as usize;
        let h = StageCharacter::SPRITE_H as usize;

        // Top 4 rows must remain transparent (crown not clipped at top edge)
        let top_opaque = (0..4)
            .flat_map(|y| (0..w).map(move |x| raw[(y * w + x) * 4 + 3]))
            .any(|a| a > 0);
        assert!(!top_opaque, "Top of sprite should have headroom above crown");

        // Bottom 4 rows must remain transparent (feet not clipped at bottom edge)
        let bot_opaque = ((h - 4)..h)
            .flat_map(|y| (0..w).map(move |x| raw[(y * w + x) * 4 + 3]))
            .any(|a| a > 0);
        assert!(!bot_opaque, "Bottom of sprite should have margin below feet");

        // Gold crown pixels must be visible near the top of the head
        let has_gold = raw.chunks_exact(4).any(|px| px[3] > 200 && px[0] > 170 && px[1] > 120 && px[2] < 60);
        assert!(has_gold, "Expected gold crown pixels to be rendered outward-facing");
    }

    #[test]
    fn bent_knees_stay_watertight_without_horizontal_gap() {
        let aprogg = image::load_from_memory(include_bytes!("../assets/skins/aprogg.png"))
            .unwrap()
            .to_rgba8();
        let mut ch = StageCharacter::new(aprogg, false, None, false);
        ch.pose.l_knee = 0.45;
        ch.pose.r_knee = 0.45;
        ch.pose.l_leg_x = 0.0;
        ch.pose.r_leg_x = 0.0;

        let raw = ch.render_sprite();
        let w = StageCharacter::SPRITE_W as usize;
        // Center of left leg x (~130 + 16 = ~146) along vertical knee region (y ~ 225..295) must be solid opaque
        let leg_x = w / 2 + 16;
        let opaque_rows = (225..295)
            .filter(|&y| raw[(y * w + leg_x) * 4 + 3] > 200)
            .count();
        assert!(opaque_rows >= 65, "Expected continuous leg pixels across knee, got {opaque_rows}");
    }
}
