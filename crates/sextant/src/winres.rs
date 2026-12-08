//! The Windows program icon, drawn in code and packed as a compiled resource file (`.res`).
//!
//! The build script includes this file (`#[path]`) and, when building for Windows with MSVC,
//! hands the `.res` to the linker, which embeds it: Explorer, the Start Menu shortcut and the
//! taskbar then show the compass. The crate compiles it only for its tests, so the encoders are
//! checked on every system. No external art and no resource compiler (`rc.exe`) are involved.
//!
//! The drawing is the launcher icon of the Linux build (`install::ICON_SVG`): a dark rounded
//! square, a gold ring and a gold four-pointed star, in a 64-unit square.

/// The sizes Windows asks for: small icons (16, 20 at 125 %, 24 at 150 %, 32 at 200 %), Explorer
/// views (32, 48) and large tiles (256).
pub const SIZES: [u32; 7] = [16, 20, 24, 32, 40, 48, 256];

const BACKGROUND: [u8; 3] = [0x14, 0x13, 0x0f];
const GOLD: [u8; 3] = [0xe6, 0xb4, 0x50];

/// The star's edge in the quadrant right of and above the centre, in units from the centre:
/// the quadratic curve from the top point (0, 28) through the control (2, 2) to the right point
/// (28, 0). Returns the edge's height above `u`, or `None` past the right point.
fn star_edge(u: f32) -> Option<f32> {
    if !(0.0..=28.0).contains(&u) {
        return None;
    }
    // u(t) = 4t + 24t², v(t) = 28 − 52t + 24t².
    let t = (-4.0 + (16.0 + 96.0 * u).sqrt()) / 48.0;
    Some(28.0 - 52.0 * t + 24.0 * t * t)
}

/// What covers the point (x, y) of the 64-unit drawing: `Some(colour)` or nothing.
fn paint(x: f32, y: f32) -> Option<[u8; 3]> {
    let (u, v) = ((x - 32.0).abs(), (y - 32.0).abs());
    if star_edge(u).is_some_and(|edge| v <= edge) {
        return Some(GOLD);
    }
    if ((u * u + v * v).sqrt() - 14.0).abs() <= 1.25 {
        return Some(GOLD);
    }
    // The rounded square: radius 14 at the corners.
    let (cu, cv) = ((u - 18.0).max(0.0), (v - 18.0).max(0.0));
    if u <= 32.0 && v <= 32.0 && cu * cu + cv * cv <= 14.0 * 14.0 {
        return Some(BACKGROUND);
    }
    None
}

/// The icon at `size`×`size` pixels, as straight-alpha RGBA rows from the top. Each pixel is
/// averaged from 4×4 samples so edges are smooth.
pub fn render(size: u32) -> Vec<u8> {
    const N: u32 = 4;
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    let unit = 64.0 / size as f32;
    for py in 0..size {
        for px in 0..size {
            let mut sum = [0u32; 4];
            for sy in 0..N {
                for sx in 0..N {
                    let x = (px as f32 + (sx as f32 + 0.5) / N as f32) * unit;
                    let y = (py as f32 + (sy as f32 + 0.5) / N as f32) * unit;
                    if let Some(c) = paint(x, y) {
                        for i in 0..3 {
                            sum[i] += u32::from(c[i]);
                        }
                        sum[3] += 255;
                    }
                }
            }
            let covered = sum[3] / 255;
            // Colours are averaged over the covered samples only (straight alpha).
            let mean = |channel: u32| channel.checked_div(covered).unwrap_or(0) as u8;
            if covered == 0 {
                out.extend_from_slice(&[0, 0, 0, 0]);
            } else {
                out.extend_from_slice(&[mean(sum[0]), mean(sum[1]), mean(sum[2]), (sum[3] / (N * N)) as u8]);
            }
        }
    }
    out
}

/// One icon image as Windows stores it inside an `.ico` or an `RT_ICON` resource: a
/// `BITMAPINFOHEADER` with doubled height, 32-bit BGRA rows from the bottom, then the 1-bit AND
/// mask (set where the pixel is fully transparent), rows padded to 4 bytes.
pub fn dib(size: u32, rgba: &[u8]) -> Vec<u8> {
    assert_eq!(rgba.len(), (size * size * 4) as usize);
    let mask_row = size.div_ceil(32) * 4;
    let mut out = Vec::new();
    let header: [u32; 10] = [40, size, size * 2, 0, 0, size * size * 4 + mask_row * size, 0, 0, 0, 0];
    for (i, v) in header.iter().enumerate() {
        match i {
            // biPlanes (1) and biBitCount (32) share the fourth DWORD.
            3 => {
                out.extend_from_slice(&1u16.to_le_bytes());
                out.extend_from_slice(&32u16.to_le_bytes());
            }
            _ => out.extend_from_slice(&v.to_le_bytes()),
        }
    }
    for y in (0..size).rev() {
        for x in 0..size {
            let i = ((y * size + x) * 4) as usize;
            out.extend_from_slice(&[rgba[i + 2], rgba[i + 1], rgba[i], rgba[i + 3]]);
        }
    }
    for y in (0..size).rev() {
        let mut row = vec![0u8; mask_row as usize];
        for x in 0..size {
            if rgba[((y * size + x) * 4 + 3) as usize] == 0 {
                row[(x / 8) as usize] |= 0x80 >> (x % 8);
            }
        }
        out.extend_from_slice(&row);
    }
    out
}

/// Every size, rendered and encoded.
pub fn images() -> Vec<(u32, Vec<u8>)> {
    SIZES.iter().map(|&s| (s, dib(s, &render(s)))).collect()
}

/// The images as an `.ico` file (for a shortcut or anything that wants a file).
#[cfg_attr(not(test), allow(dead_code))]
pub fn ico(images: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&[0, 0, 1, 0]);
    out.extend_from_slice(&(images.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * images.len() as u32;
    for (size, data) in images {
        out.extend_from_slice(&[(*size % 256) as u8, (*size % 256) as u8, 0, 0]);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += data.len() as u32;
    }
    for (_, data) in images {
        out.extend_from_slice(data);
    }
    out
}

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
/// `MOVEABLE | PURE | DISCARDABLE`, what `rc.exe` writes for icons.
const ICON_FLAGS: u16 = 0x1030;
/// English (United States), `rc.exe`'s default.
const LANGUAGE: u16 = 0x0409;

/// One entry of a `.res` file: a 32-byte header with numeric type and name, then the data,
/// padded to 4 bytes.
fn res_entry(out: &mut Vec<u8>, kind: u16, name: u16, flags: u16, data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&32u32.to_le_bytes());
    out.extend_from_slice(&[0xff, 0xff]);
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(&[0xff, 0xff]);
    out.extend_from_slice(&name.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&LANGUAGE.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // Version
    out.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
    out.extend_from_slice(data);
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

/// The resource ID of the icon group. The lowest group ID is the program's icon, the one
/// `IShellLinkW::SetIconLocation(exe, 0)` and Explorer show.
pub const ICON_GROUP_ID: u16 = 1;

/// A compiled resource file (the format `rc.exe` writes and `link.exe` accepts as an input)
/// holding one `RT_ICON` per image and the `RT_GROUP_ICON` that lists them.
pub fn res(images: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    // Every .res file starts with an empty entry (type 0, name 0) that marks the format.
    res_entry(&mut out, 0, 0, 0, &[]);
    for (i, (_, data)) in images.iter().enumerate() {
        res_entry(&mut out, RT_ICON, i as u16 + 1, ICON_FLAGS, data);
    }
    let mut group = Vec::new();
    group.extend_from_slice(&[0, 0, 1, 0]);
    group.extend_from_slice(&(images.len() as u16).to_le_bytes());
    for (i, (size, data)) in images.iter().enumerate() {
        group.extend_from_slice(&[(*size % 256) as u8, (*size % 256) as u8, 0, 0]);
        group.extend_from_slice(&1u16.to_le_bytes());
        group.extend_from_slice(&32u16.to_le_bytes());
        group.extend_from_slice(&(data.len() as u32).to_le_bytes());
        group.extend_from_slice(&(i as u16 + 1).to_le_bytes());
    }
    res_entry(&mut out, RT_GROUP_ICON, ICON_GROUP_ID, ICON_FLAGS, &group);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u32_at(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
    }

    fn u16_at(b: &[u8], at: usize) -> u16 {
        u16::from_le_bytes(b[at..at + 2].try_into().unwrap())
    }

    #[test]
    fn drawing_has_the_compass() {
        let px = render(64);
        let at = |x: u32, y: u32| &px[((y * 64 + x) * 4) as usize..((y * 64 + x) * 4 + 4) as usize];
        // The centre and an arm of the star are gold, a corner is transparent, the area between
        // the star's arms (inside the rounded square) is the dark background.
        assert_eq!(&at(32, 32)[..3], &GOLD);
        assert_eq!(at(32, 32)[3], 255);
        assert_eq!(&at(32, 14)[..3], &GOLD);
        assert_eq!(at(0, 0)[3], 0);
        assert_eq!(at(10, 10), &[BACKGROUND[0], BACKGROUND[1], BACKGROUND[2], 255]);
        // A point on the ring between the arms: 14 units from the centre on the diagonal.
        let d = 32.0 + 14.0 / 2f32.sqrt();
        assert_eq!(&at(d as u32, d as u32)[..3], &GOLD);
        // Edges are blended, not hard.
        assert!(px.chunks(4).any(|p| p[3] > 0 && p[3] < 255));
    }

    #[test]
    fn dib_layout() {
        let data = dib(16, &render(16));
        assert_eq!(u32_at(&data, 0), 40);
        assert_eq!(u32_at(&data, 4), 16);
        assert_eq!(u32_at(&data, 8), 32, "height counts the XOR and AND bitmaps");
        assert_eq!(u16_at(&data, 12), 1);
        assert_eq!(u16_at(&data, 14), 32);
        assert_eq!(data.len(), 40 + 16 * 16 * 4 + 16 * 4);
        // The bottom-left pixel (first in the file) is a transparent corner: mask bit set.
        assert_eq!(data[40 + 3], 0);
        assert_eq!(data[40 + 16 * 16 * 4] & 0x80, 0x80);
        // 20 pixels need 3 mask bytes, padded to 4.
        assert_eq!(dib(20, &render(20)).len(), 40 + 20 * 20 * 4 + 20 * 4);
    }

    #[test]
    fn ico_directory() {
        let imgs = images();
        let file = ico(&imgs);
        assert_eq!(&file[..6], &[0, 0, 1, 0, SIZES.len() as u8, 0]);
        let mut expected = 6 + 16 * SIZES.len() as u32;
        for (i, (size, data)) in imgs.iter().enumerate() {
            let e = 6 + 16 * i;
            assert_eq!(file[e], (*size % 256) as u8, "256 is written as 0");
            assert_eq!(u32_at(&file, e + 8), data.len() as u32);
            assert_eq!(u32_at(&file, e + 12), expected);
            expected += data.len() as u32;
        }
        assert_eq!(file.len() as u32, expected);
    }

    #[test]
    fn res_file_walks_cleanly() {
        let imgs = images();
        let file = res(&imgs);
        let mut at = 0;
        let mut seen = Vec::new();
        while at < file.len() {
            assert_eq!(at % 4, 0);
            let size = u32_at(&file, at) as usize;
            assert_eq!(u32_at(&file, at + 4), 32);
            assert_eq!(u16_at(&file, at + 8), 0xffff);
            let kind = u16_at(&file, at + 10);
            assert_eq!(u16_at(&file, at + 12), 0xffff);
            let name = u16_at(&file, at + 14);
            seen.push((kind, name, size));
            at += (32 + size).div_ceil(4) * 4;
        }
        assert_eq!(at, file.len());
        assert_eq!(seen[0], (0, 0, 0));
        assert_eq!(seen.iter().filter(|s| s.0 == RT_ICON).count(), SIZES.len());
        let group = seen.last().unwrap();
        assert_eq!((group.0, group.1, group.2), (RT_GROUP_ICON, ICON_GROUP_ID, 6 + 14 * SIZES.len()));
    }
}
