//! 3D models (STL, OBJ, glTF and GLB) as triangles, and a small software renderer that draws
//! them shaded from any angle, so Quick Look can turn a model with the mouse. Only geometry is
//! read: no textures or materials. glTF buffers come from the GLB itself, `data:` URIs, or files
//! next to the `.gltf` (never from elsewhere on disk).

use std::path::Path;

use base64::Engine;
use xx_core::cloud;

/// Files larger than this aren't read.
pub const MAX_FILE: u64 = 256 * 1024 * 1024;
/// Triangles kept; a larger model is drawn in part and says so.
pub const MAX_TRIANGLES: usize = 4_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Stl,
    Obj,
    Gltf,
    Glb,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mesh {
    pub positions: Vec<[f32; 3]>,
    pub triangles: Vec<[u32; 3]>,
    /// More triangles than [`MAX_TRIANGLES`].
    pub truncated: bool,
}

impl Mesh {
    /// The smallest and largest corner of the box around every vertex in use.
    pub fn bounds(&self) -> Option<([f32; 3], [f32; 3])> {
        let mut it = self
            .triangles
            .iter()
            .flatten()
            .filter_map(|&i| self.positions.get(i as usize));
        let first = *it.next()?;
        Some(it.fold((first, first), |(mut lo, mut hi), p| {
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
            (lo, hi)
        }))
    }

    fn add(&mut self, t: [u32; 3]) -> bool {
        if self.triangles.len() >= MAX_TRIANGLES {
            self.truncated = true;
            return false;
        }
        let n = self.positions.len() as u32;
        if t.iter().all(|&i| i < n) {
            self.triangles.push(t);
        }
        true
    }
}

/// Read the model at `path`.
pub fn load(path: &Path, format: Format) -> Result<Mesh, String> {
    let _local = cloud::no_downloads();
    cloud::local(path).map_err(|e| e.to_string())?;
    let len = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if len > MAX_FILE {
        return Err("Too large to preview".into());
    }
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    let dir = path.parent();
    let mesh = match format {
        Format::Stl => stl(&data)?,
        Format::Obj => obj(&String::from_utf8_lossy(&data))?,
        Format::Gltf => gltf(&data, None, dir)?,
        Format::Glb => glb(&data, dir)?,
    };
    if mesh.triangles.is_empty() {
        return Err("No triangles to show".into());
    }
    Ok(mesh)
}

fn f32_at(d: &[u8], at: usize) -> Option<f32> {
    d.get(at..at + 4)
        .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
}

fn u32_at(d: &[u8], at: usize) -> Option<u32> {
    d.get(at..at + 4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
}

/// Binary STL (80-byte header, count, 50 bytes a triangle) or ASCII (`vertex x y z`).
pub fn stl(data: &[u8]) -> Result<Mesh, String> {
    let mut m = Mesh::default();
    let count = u32_at(data, 80).unwrap_or(0) as usize;
    let binary = data.len() >= 84 && count.checked_mul(50).map(|n| n + 84) == Some(data.len());
    if binary {
        for t in 0..count {
            let at = 84 + t * 50 + 12;
            let v = |k: usize| -> [f32; 3] {
                let o = at + k * 12;
                [
                    f32_at(data, o).unwrap_or(0.),
                    f32_at(data, o + 4).unwrap_or(0.),
                    f32_at(data, o + 8).unwrap_or(0.),
                ]
            };
            let n = m.positions.len() as u32;
            m.positions.extend([v(0), v(1), v(2)]);
            if !m.add([n, n + 1, n + 2]) {
                m.positions.truncate(n as usize);
                break;
            }
        }
        return Ok(m);
    }
    let text = String::from_utf8_lossy(data);
    if !text.trim_start().starts_with("solid") {
        return Err("Not an STL file".into());
    }
    let mut corner = Vec::with_capacity(3);
    for line in text.lines() {
        let mut w = line.split_whitespace();
        if w.next() != Some("vertex") {
            continue;
        }
        let v: Vec<f32> = w.filter_map(|x| x.parse().ok()).collect();
        let [x, y, z] = v[..] else {
            return Err("A vertex without three numbers".into());
        };
        corner.push([x, y, z]);
        if corner.len() == 3 {
            let n = m.positions.len() as u32;
            m.positions.append(&mut corner);
            if !m.add([n, n + 1, n + 2]) {
                break;
            }
        }
    }
    Ok(m)
}

/// Wavefront OBJ: `v` lines and `f` lines (polygons as fans; `i/t/n` and negative indices).
pub fn obj(text: &str) -> Result<Mesh, String> {
    let mut m = Mesh::default();
    'lines: for line in text.lines() {
        let mut w = line.split_whitespace();
        match w.next() {
            Some("v") => {
                let v: Vec<f32> = w.take(3).filter_map(|x| x.parse().ok()).collect();
                let [x, y, z] = v[..] else {
                    return Err("A vertex without three numbers".into());
                };
                m.positions.push([x, y, z]);
            }
            Some("f") => {
                let n = m.positions.len() as i64;
                let idx: Option<Vec<u32>> = w
                    .map(|c| {
                        let i: i64 = c.split('/').next()?.parse().ok()?;
                        let i = if i < 0 { n + i } else { i - 1 };
                        (0..n).contains(&i).then_some(i as u32)
                    })
                    .collect();
                let Some(idx) = idx else { continue };
                for k in 1..idx.len().saturating_sub(1) {
                    if !m.add([idx[0], idx[k], idx[k + 1]]) {
                        break 'lines;
                    }
                }
            }
            _ => {}
        }
    }
    if m.positions.is_empty() {
        return Err("Not an OBJ model".into());
    }
    Ok(m)
}

/// A GLB container: a JSON chunk and an optional binary chunk.
pub fn glb(data: &[u8], dir: Option<&Path>) -> Result<Mesh, String> {
    if data.get(..4) != Some(b"glTF") {
        return Err("Not a GLB file".into());
    }
    let total = (u32_at(data, 8).unwrap_or(0) as usize).min(data.len());
    let (mut at, mut json, mut bin) = (12usize, None, None);
    while at + 8 <= total {
        let len = u32_at(data, at).unwrap_or(0) as usize;
        let kind = u32_at(data, at + 4).unwrap_or(0);
        let body = data
            .get(at + 8..at + 8 + len)
            .ok_or("A GLB chunk runs past the end")?;
        match kind {
            0x4E4F534A => json = Some(body),
            0x004E4942 => bin = Some(body),
            _ => {}
        }
        at += 8 + len.next_multiple_of(4);
    }
    gltf(json.ok_or("A GLB without JSON")?, bin, dir)
}

type Mat = [f32; 16];
const IDENTITY: Mat = [
    1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
];

/// Column-major `a × b`.
fn mul(a: &Mat, b: &Mat) -> Mat {
    let mut o = [0.; 16];
    for c in 0..4 {
        for r in 0..4 {
            o[c * 4 + r] = (0..4).map(|k| a[k * 4 + r] * b[c * 4 + k]).sum();
        }
    }
    o
}

fn apply(m: &Mat, p: [f32; 3]) -> [f32; 3] {
    let w = m[3] * p[0] + m[7] * p[1] + m[11] * p[2] + m[15];
    let w = if w.abs() < 1e-12 { 1. } else { w };
    [0, 1, 2].map(|r| (m[r] * p[0] + m[4 + r] * p[1] + m[8 + r] * p[2] + m[12 + r]) / w)
}

/// A node's local matrix: `matrix`, or translation × rotation × scale.
fn local(node: &serde_json::Value) -> Mat {
    let nums = |k: &str, n: usize| -> Option<Vec<f32>> {
        let a = node.get(k)?.as_array()?;
        let v: Vec<f32> = a
            .iter()
            .filter_map(|x| x.as_f64())
            .map(|x| x as f32)
            .collect();
        (v.len() == n).then_some(v)
    };
    if let Some(m) = nums("matrix", 16) {
        return m.try_into().unwrap();
    }
    let t = nums("translation", 3).unwrap_or(vec![0., 0., 0.]);
    let q = nums("rotation", 4).unwrap_or(vec![0., 0., 0., 1.]);
    let s = nums("scale", 3).unwrap_or(vec![1., 1., 1.]);
    let (x, y, z, w) = (q[0], q[1], q[2], q[3]);
    let r = [
        1. - 2. * (y * y + z * z),
        2. * (x * y + z * w),
        2. * (x * z - y * w),
        0.,
        2. * (x * y - z * w),
        1. - 2. * (x * x + z * z),
        2. * (y * z + x * w),
        0.,
        2. * (x * z + y * w),
        2. * (y * z - x * w),
        1. - 2. * (x * x + y * y),
        0.,
        0.,
        0.,
        0.,
        1.,
    ];
    let mut sm = IDENTITY;
    sm[0] = s[0];
    sm[5] = s[1];
    sm[10] = s[2];
    let mut tm = IDENTITY;
    tm[12] = t[0];
    tm[13] = t[1];
    tm[14] = t[2];
    mul(&mul(&tm, &r), &sm)
}

struct Gltf<'a> {
    doc: serde_json::Value,
    buffers: Vec<Option<std::borrow::Cow<'a, [u8]>>>,
}

impl Gltf<'_> {
    fn arr(&self, k: &str) -> &[serde_json::Value] {
        self.doc
            .get(k)
            .and_then(|v| v.as_array())
            .map_or(&[], Vec::as_slice)
    }

    /// An accessor's elements as `n` components each, converted to `f64`.
    fn read(&self, index: usize, comps: usize) -> Option<Vec<Vec<f64>>> {
        let a = self.arr("accessors").get(index)?;
        let view = self
            .arr("bufferViews")
            .get(a.get("bufferView")?.as_u64()? as usize)?;
        let buffer = self
            .buffers
            .get(view.get("buffer")?.as_u64()? as usize)?
            .as_deref()?;
        let count = a.get("count")?.as_u64()? as usize;
        let ctype = a.get("componentType")?.as_u64()?;
        let size = match ctype {
            5120 | 5121 => 1,
            5122 | 5123 => 2,
            5125 | 5126 => 4,
            _ => return None,
        };
        let start = view.get("byteOffset").and_then(|v| v.as_u64()).unwrap_or(0) as usize
            + a.get("byteOffset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        let stride = view
            .get("byteStride")
            .and_then(|v| v.as_u64())
            .map_or(size * comps, |s| s as usize);
        let view_end = view.get("byteOffset").and_then(|v| v.as_u64()).unwrap_or(0) as usize
            + view.get("byteLength")?.as_u64()? as usize;
        let mut out = Vec::with_capacity(count.min(MAX_TRIANGLES * 3));
        for e in 0..count {
            let at = start + e * stride;
            if at + size * comps > view_end.min(buffer.len()) {
                return None;
            }
            out.push(
                (0..comps)
                    .map(|c| {
                        let b = &buffer[at + c * size..at + (c + 1) * size];
                        match ctype {
                            5120 => f64::from(b[0] as i8),
                            5121 => f64::from(b[0]),
                            5122 => f64::from(i16::from_le_bytes([b[0], b[1]])),
                            5123 => f64::from(u16::from_le_bytes([b[0], b[1]])),
                            5125 => f64::from(u32::from_le_bytes(b.try_into().unwrap())),
                            _ => f64::from(f32::from_le_bytes(b.try_into().unwrap())),
                        }
                    })
                    .collect(),
            );
        }
        Some(out)
    }

    fn mesh(&self, index: usize, world: &Mat, m: &mut Mesh) -> bool {
        let Some(prims) = self
            .arr("meshes")
            .get(index)
            .and_then(|x| x.get("primitives"))
            .and_then(|p| p.as_array())
        else {
            return true;
        };
        for p in prims {
            if p.get("mode").and_then(|v| v.as_u64()).unwrap_or(4) != 4 {
                continue;
            }
            let Some(pos) = p
                .get("attributes")
                .and_then(|a| a.get("POSITION"))
                .and_then(|v| v.as_u64())
                .and_then(|i| self.read(i as usize, 3))
            else {
                continue;
            };
            // Many parts may share one list of points without a triangle to count.
            if m.positions.len() + pos.len() > MAX_TRIANGLES * 3 {
                m.truncated = true;
                return false;
            }
            let base = m.positions.len() as u32;
            m.positions.extend(
                pos.iter()
                    .map(|v| apply(world, [v[0] as f32, v[1] as f32, v[2] as f32])),
            );
            let indices: Vec<u32> = match p.get("indices").and_then(|v| v.as_u64()) {
                Some(i) => match self.read(i as usize, 1) {
                    Some(ix) => ix.iter().map(|v| v[0] as u32).collect(),
                    None => continue,
                },
                None => (0..pos.len() as u32).collect(),
            };
            for t in indices.as_chunks::<3>().0 {
                if !m.add([base + t[0], base + t[1], base + t[2]]) {
                    return false;
                }
            }
        }
        true
    }

    /// `drawn` has a place for each node. One that is listed twice, or within itself, is drawn once:
    /// each has one parent, and a few that name each other twice would never end.
    fn node(
        &self,
        index: usize,
        parent: &Mat,
        depth: u32,
        drawn: &mut [bool],
        m: &mut Mesh,
    ) -> bool {
        if depth > 64 || drawn.get(index).is_none_or(|drawn| *drawn) {
            return true;
        }
        drawn[index] = true;
        let Some(node) = self.arr("nodes").get(index) else {
            return true;
        };
        let world = mul(parent, &local(node));
        if let Some(mesh) = node.get("mesh").and_then(|v| v.as_u64())
            && !self.mesh(mesh as usize, &world, m)
        {
            return false;
        }
        for c in node
            .get("children")
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
        {
            if let Some(c) = c.as_u64()
                && !self.node(c as usize, &world, depth + 1, drawn, m)
            {
                return false;
            }
        }
        true
    }
}

/// A buffer `uri`'s bytes: a base64 `data:` URI, or a file beside the model with no `..`.
fn buffer(uri: &str, dir: Option<&Path>) -> Option<Vec<u8>> {
    if let Some(rest) = uri.strip_prefix("data:") {
        let (_, b64) = rest.split_once(";base64,")?;
        return base64::engine::general_purpose::STANDARD.decode(b64).ok();
    }
    let name = percent_decode(uri);
    let rel = Path::new(&name);
    if uri.contains(':')
        || rel.is_absolute()
        || rel
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return None;
    }
    let path = dir?.join(rel);
    let _local = cloud::no_downloads();
    cloud::local(&path).ok()?;
    if std::fs::metadata(&path).ok()?.len() > MAX_FILE {
        return None;
    }
    std::fs::read(path).ok()
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let Some(v) = s
                .get(i + 1..i + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// glTF JSON, with the GLB's binary chunk if any, and the folder for external buffers.
pub fn gltf(json: &[u8], bin: Option<&[u8]>, dir: Option<&Path>) -> Result<Mesh, String> {
    let doc: serde_json::Value = serde_json::from_slice(json).map_err(|e| e.to_string())?;
    if doc.get("asset").is_none() {
        return Err("Not a glTF file".into());
    }
    let mut g = Gltf {
        doc,
        buffers: Vec::new(),
    };
    g.buffers = g
        .arr("buffers")
        .iter()
        .enumerate()
        .map(|(i, b)| match b.get("uri").and_then(|u| u.as_str()) {
            Some(uri) => buffer(uri, dir).map(std::borrow::Cow::Owned),
            None if i == 0 => bin.map(std::borrow::Cow::Borrowed),
            None => None,
        })
        .collect();
    let mut m = Mesh::default();
    let scene = g.doc.get("scene").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
    let roots: Vec<usize> = g
        .arr("scenes")
        .get(scene)
        .and_then(|s| s.get("nodes"))
        .and_then(|n| n.as_array())
        .map(|n| {
            n.iter()
                .filter_map(|v| v.as_u64())
                .map(|v| v as usize)
                .collect()
        })
        .unwrap_or_default();
    if roots.is_empty() {
        // No scene: every mesh as it is.
        for i in 0..g.arr("meshes").len() {
            if !g.mesh(i, &IDENTITY, &mut m) {
                break;
            }
        }
    } else {
        let mut drawn = vec![false; g.arr("nodes").len()];
        for r in roots {
            if !g.node(r, &IDENTITY, 0, &mut drawn, &mut m) {
                break;
            }
        }
    }
    if m.triangles.is_empty() {
        let compressed = g
            .arr("extensionsUsed")
            .iter()
            .any(|e| e.as_str() == Some("KHR_draco_mesh_compression"));
        return Err(if compressed {
            "Compressed (Draco) meshes can't be shown".into()
        } else {
            "No triangles to show".into()
        });
    }
    Ok(m)
}

/// How to draw: colours as RGBA bytes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    pub background: [u8; 4],
    pub surface: [u8; 3],
}

/// Draw `mesh` turned by `yaw` (about the vertical axis) and `pitch` (radians), fitted to a
/// `w × h` RGBA image, lit from the upper left and shaded on both sides.
pub fn render(mesh: &Mesh, yaw: f32, pitch: f32, w: usize, h: usize, style: Style) -> Vec<u8> {
    let mut img: Vec<u8> = style
        .background
        .iter()
        .copied()
        .cycle()
        .take(w * h * 4)
        .collect();
    let Some((lo, hi)) = mesh.bounds() else {
        return img;
    };
    if w == 0 || h == 0 {
        return img;
    }
    let c = [0, 1, 2].map(|k| (lo[k] + hi[k]) / 2.);
    let radius = (0..3)
        .map(|k| (hi[k] - lo[k]) / 2.)
        .map(|d| d * d)
        .sum::<f32>()
        .sqrt()
        .max(1e-9);
    let scale = 0.92 * (w.min(h) as f32) / 2. / radius;
    let (sy, cy) = yaw.sin_cos();
    let (sp, cp) = pitch.sin_cos();
    // View space: x right, y up, z toward the viewer.
    let view: Vec<[f32; 3]> = mesh
        .positions
        .iter()
        .map(|p| {
            let (x, y, z) = (p[0] - c[0], p[1] - c[1], p[2] - c[2]);
            let (x, z) = (x * cy + z * sy, -x * sy + z * cy);
            let (y, z) = (y * cp - z * sp, y * sp + z * cp);
            [
                w as f32 / 2. + x * scale,
                h as f32 / 2. - y * scale,
                z * scale,
            ]
        })
        .collect();
    let light = {
        let l = [-0.4f32, 0.6, 0.7];
        let n = (l[0] * l[0] + l[1] * l[1] + l[2] * l[2]).sqrt();
        l.map(|v| v / n)
    };
    let mut depth = vec![f32::NEG_INFINITY; w * h];
    for t in &mesh.triangles {
        let [a, b, cc] = t.map(|i| view[i as usize]);
        // The normal in view space (screen y points down, so flip it back).
        let (ux, uy, uz) = (b[0] - a[0], -(b[1] - a[1]), b[2] - a[2]);
        let (vx, vy, vz) = (cc[0] - a[0], -(cc[1] - a[1]), cc[2] - a[2]);
        let n = [uy * vz - uz * vy, uz * vx - ux * vz, ux * vy - uy * vx];
        let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        if len == 0. {
            continue;
        }
        let lambert = ((n[0] * light[0] + n[1] * light[1] + n[2] * light[2]) / len).abs();
        let shade = 0.28 + 0.72 * lambert;
        let colour = style
            .surface
            .map(|v| (f32::from(v) * shade).min(255.) as u8);
        let area = (b[0] - a[0]) * (cc[1] - a[1]) - (b[1] - a[1]) * (cc[0] - a[0]);
        if area.abs() < 1e-12 {
            continue;
        }
        let x0 = a[0].min(b[0]).min(cc[0]).floor().max(0.) as usize;
        let x1 = (a[0].max(b[0]).max(cc[0]).ceil() as isize).min(w as isize - 1);
        let y0 = a[1].min(b[1]).min(cc[1]).floor().max(0.) as usize;
        let y1 = (a[1].max(b[1]).max(cc[1]).ceil() as isize).min(h as isize - 1);
        if x1 < 0 || y1 < 0 {
            continue;
        }
        for y in y0..=y1 as usize {
            let py = y as f32 + 0.5;
            for x in x0..=x1 as usize {
                let px = x as f32 + 0.5;
                let w0 = ((b[0] - px) * (cc[1] - py) - (b[1] - py) * (cc[0] - px)) / area;
                let w1 = ((cc[0] - px) * (a[1] - py) - (cc[1] - py) * (a[0] - px)) / area;
                let w2 = 1. - w0 - w1;
                if w0 < 0. || w1 < 0. || w2 < 0. {
                    continue;
                }
                let z = w0 * a[2] + w1 * b[2] + w2 * cc[2];
                let i = y * w + x;
                if z > depth[i] {
                    depth[i] = z;
                    img[i * 4..i * 4 + 3].copy_from_slice(&colour);
                    img[i * 4 + 3] = 255;
                }
            }
        }
    }
    img
}

#[cfg(test)]
mod tests {
    use super::*;

    const CUBE_OBJ: &str = "# cube\nv 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nv 0 0 1\nv 1 0 1\nv 1 1 1\nv 0 1 1\n\
        f 1 2 3 4\nf 5/1 6/2 7/3 8/4\nf 1//1 2//1 6//1 5//1\nf -5 -6 -2 -1\nf 1 4 8 5\nf 2 3 7 6\nf 1 2 99\n";

    #[test]
    fn obj_faces_become_fans() {
        let m = obj(CUBE_OBJ).unwrap();
        assert_eq!(m.positions.len(), 8);
        assert_eq!(m.triangles.len(), 12, "six quads; the bad face is skipped");
        assert_eq!(m.triangles[0], [0, 1, 2]);
        assert_eq!(m.triangles[1], [0, 2, 3]);
        // Negative indices count back from the last vertex.
        assert_eq!(m.triangles[6], [3, 2, 6]);
        assert_eq!(m.bounds(), Some(([0., 0., 0.], [1., 1., 1.])));
        assert!(obj("hello").is_err());
    }

    fn binary_stl(tris: &[[[f32; 3]; 3]]) -> Vec<u8> {
        let mut d = vec![0u8; 80];
        d.extend((tris.len() as u32).to_le_bytes());
        for t in tris {
            d.extend([0u8; 12]);
            for v in t {
                for c in v {
                    d.extend(c.to_le_bytes());
                }
            }
            d.extend([0u8; 2]);
        }
        d
    }

    #[test]
    fn stl_binary_and_ascii() {
        let tri = [[0., 0., 0.], [2., 0., 0.], [0., 3., 0.]];
        let mut b = binary_stl(&[tri, tri]);
        // A binary file whose header starts with "solid" is still binary (its size says so).
        b[..5].copy_from_slice(b"solid");
        let m = stl(&b).unwrap();
        assert_eq!(m.triangles.len(), 2);
        assert_eq!(m.bounds(), Some(([0., 0., 0.], [2., 3., 0.])));
        let a = stl(b"solid t\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 1 0\nendloop\nendfacet\nendsolid t\n").unwrap();
        assert_eq!(a.triangles, [[0, 1, 2]]);
        assert!(stl(b"garbage").is_err());
    }

    fn minimal_gltf(uri: &str) -> String {
        format!(
            r#"{{"asset":{{"version":"2.0"}},"scene":0,"scenes":[{{"nodes":[0]}}],
            "nodes":[{{"children":[1],"translation":[10,0,0]}},{{"mesh":0,"scale":[2,2,2]}}],
            "meshes":[{{"primitives":[{{"attributes":{{"POSITION":0}},"indices":1}}]}}],
            "accessors":[{{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"}},
                         {{"bufferView":1,"componentType":5123,"count":3,"type":"SCALAR"}}],
            "bufferViews":[{{"buffer":0,"byteOffset":0,"byteLength":36}},{{"buffer":0,"byteOffset":36,"byteLength":6}}],
            "buffers":[{{"byteLength":42{uri}}}]}}"#
        )
    }

    fn gltf_bin() -> Vec<u8> {
        let mut bin = Vec::new();
        for v in [0f32, 0., 0., 1., 0., 0., 0., 1., 0.] {
            bin.extend(v.to_le_bytes());
        }
        for i in [0u16, 1, 2] {
            bin.extend(i.to_le_bytes());
        }
        bin
    }

    #[test]
    fn gltf_buffers_and_node_transforms() {
        let bin = gltf_bin();
        // A data: URI.
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bin);
        let m = gltf(
            minimal_gltf(&format!(
                r#","uri":"data:application/octet-stream;base64,{b64}""#
            ))
            .as_bytes(),
            None,
            None,
        )
        .unwrap();
        assert_eq!(m.triangles, [[0, 1, 2]]);
        // Scaled by 2 in its node, then moved 10 along x by the parent.
        assert_eq!(m.positions, [[10., 0., 0.], [12., 0., 0.], [10., 2., 0.]]);
        // A file beside it, with a space in its name.
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("my buf.bin"), &bin).unwrap();
        let json = minimal_gltf(r#","uri":"my%20buf.bin""#);
        assert_eq!(
            gltf(json.as_bytes(), None, Some(d.path()))
                .unwrap()
                .triangles
                .len(),
            1
        );
        // Never a file outside the model's folder.
        let sub = d.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        let json = minimal_gltf(r#","uri":"../my%20buf.bin""#);
        assert!(gltf(json.as_bytes(), None, Some(&sub)).is_err());
        let json = minimal_gltf(&format!(
            r#","uri":"{}""#,
            d.path().join("my buf.bin").display()
        ));
        assert!(gltf(json.as_bytes(), None, Some(&sub)).is_err());
        // GLB: the same document with the buffer in the binary chunk.
        let json = minimal_gltf("");
        let mut jb = json.into_bytes();
        while !jb.len().is_multiple_of(4) {
            jb.push(b' ');
        }
        let mut binc = bin.clone();
        while !binc.len().is_multiple_of(4) {
            binc.push(0);
        }
        let mut glb_data = b"glTF".to_vec();
        glb_data.extend(2u32.to_le_bytes());
        glb_data.extend(((12 + 8 + jb.len() + 8 + binc.len()) as u32).to_le_bytes());
        glb_data.extend((jb.len() as u32).to_le_bytes());
        glb_data.extend(0x4E4F534Au32.to_le_bytes());
        glb_data.extend(&jb);
        glb_data.extend((binc.len() as u32).to_le_bytes());
        glb_data.extend(0x004E4942u32.to_le_bytes());
        glb_data.extend(&binc);
        assert_eq!(glb(&glb_data, None).unwrap().triangles.len(), 1);
        assert!(glb(b"nope", None).is_err());
        // Accessors that run past their buffer are skipped, not read out of bounds.
        assert!(gltf(minimal_gltf("").as_bytes(), Some(&bin[..20]), None).is_err());
    }

    /// A cyclic node graph ends instead of recursing forever, also when it branches.
    #[test]
    fn gltf_cycles_end() {
        let bin = gltf_bin();
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bin);
        let json = minimal_gltf(&format!(
            r#","uri":"data:application/octet-stream;base64,{b64}""#
        ))
        .replace(
            r#"{"mesh":0,"scale":[2,2,2]}"#,
            r#"{"mesh":0,"children":[0,1,0,1]}"#,
        );
        let m = gltf(json.as_bytes(), None, None).unwrap();
        assert_eq!(m.triangles.len(), 1);
    }

    #[test]
    fn renders_a_shaded_cube() {
        let m = obj(CUBE_OBJ).unwrap();
        let style = Style {
            background: [10, 20, 30, 255],
            surface: [200, 200, 200],
        };
        let img = render(&m, 0.6, 0.4, 64, 48, style);
        assert_eq!(img.len(), 64 * 48 * 4);
        let px = |x: usize, y: usize| &img[(y * 64 + x) * 4..(y * 64 + x) * 4 + 4];
        assert_eq!(px(0, 0), [10, 20, 30, 255], "the corner is background");
        let centre = px(32, 24);
        assert_ne!(centre, [10, 20, 30, 255], "the centre is the cube");
        assert!(centre[0] > 50 && centre[0] <= 200);
        // Faces facing different ways get different shades.
        let shades: std::collections::HashSet<u8> = img
            .chunks(4)
            .filter(|p| p != &[10, 20, 30, 255])
            .map(|p| p[0])
            .collect();
        assert!(shades.len() >= 2);
        // Turned, the picture changes; empty meshes draw only the background.
        assert_ne!(render(&m, 1.4, 0.4, 64, 48, style), img);
        let empty = render(&Mesh::default(), 0., 0., 4, 4, style);
        assert!(empty.chunks(4).all(|p| p == [10, 20, 30, 255]));
    }
}
