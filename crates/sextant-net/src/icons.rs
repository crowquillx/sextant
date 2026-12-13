//! Item and currency icons, downloaded once and kept on disk.
//!
//! The trade static data and the poe.ninja exchange overviews give CDN-relative paths
//! (`/gen/image/…/CurrencyRerollMagic.png`); poe.ninja item overviews and stash items
//! give absolute URLs, on `web.poecdn.com` or, for Path of Exile 2 exchange items,
//! `assets.poe.ninja`. Those are WebP images and are stored as PNG, the one format the
//! overlay draws. No cookie or session is ever sent with these requests.

use crate::error::NetError;
use crate::http::{DEFAULT_USER_AGENT, HttpRequest, Transport, UreqTransport};
use crate::trade::ClientConfig;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Origin of the game's image CDN.
pub const ICON_CDN: &str = "https://web.poecdn.com";

/// Hosts an icon may be downloaded from.
pub const ICON_HOSTS: &[&str] = &["web.poecdn.com", "www.pathofexile.com", "poe.ninja", "assets.poe.ninja"];

/// Largest icon accepted, in bytes.
pub const MAX_ICON_BYTES: u64 = 1024 * 1024;

/// Largest width or height of an icon, in pixels.
const MAX_ICON_SIDE: u32 = 512;

const PNG_SIGNATURE: &[u8] = &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

fn is_webp(bytes: &[u8]) -> bool {
    bytes.len() > 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP"
}

/// A WebP image as PNG; for an animated one, its first frame.
fn webp_to_png(bytes: &[u8]) -> Result<Vec<u8>, NetError> {
    let bad = |e: &dyn std::fmt::Display| NetError::Decode(format!("icon is not a readable WebP image: {e}"));
    let mut dec = image_webp::WebPDecoder::new(std::io::Cursor::new(bytes)).map_err(|e| bad(&e))?;
    let (w, h) = dec.dimensions();
    if w == 0 || h == 0 || w > MAX_ICON_SIDE || h > MAX_ICON_SIDE {
        return Err(NetError::Decode(format!("icon is {w}×{h} pixels")));
    }
    let mut pixels = vec![0; dec.output_buffer_size().ok_or_else(|| bad(&"too large"))?];
    dec.read_image(&mut pixels).map_err(|e| bad(&e))?;
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, w, h);
    enc.set_color(if dec.has_alpha() { png::ColorType::Rgba } else { png::ColorType::Rgb });
    enc.set_depth(png::BitDepth::Eight);
    let encode = |e: png::EncodingError| NetError::Decode(format!("icon could not be stored as PNG: {e}"));
    let mut writer = enc.write_header().map_err(encode)?;
    writer.write_image_data(&pixels).map_err(encode)?;
    writer.finish().map_err(encode)?;
    Ok(out)
}

/// Absolute URL of an icon: CDN-relative paths (`/gen/image/…`, with or without the
/// leading slash) are placed on [`ICON_CDN`], protocol-relative URLs get `https:`,
/// absolute URLs are returned unchanged.
pub fn static_icon_url(image_path: &str) -> String {
    let p = image_path.trim();
    if p.contains("://") {
        p.to_string()
    } else if let Some(rest) = p.strip_prefix("//") {
        format!("https://{rest}")
    } else {
        format!("{ICON_CDN}/{}", p.trim_start_matches('/'))
    }
}

/// Resolves and checks an icon reference: HTTPS only, host on the allow-list, no
/// user info, port, whitespace or control characters.
fn checked_url(url_or_path: &str) -> Result<String, NetError> {
    let url = static_icon_url(url_or_path);
    let refuse = |why: &str| NetError::InvalidInput(format!("icon URL refused ({why})"));
    if url_or_path.trim().is_empty() {
        return Err(refuse("empty"));
    }
    if url.len() > 2048 || url.chars().any(|c| c.is_whitespace() || c.is_control() || c == '\\') {
        return Err(refuse("malformed"));
    }
    let rest = url.strip_prefix("https://").ok_or_else(|| refuse("not HTTPS"))?;
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    // Exact match: user info (`a@b`), ports and look-alike suffixes all fail here.
    if !ICON_HOSTS.contains(&host) {
        return Err(refuse("host not allowed"));
    }
    Ok(url)
}

/// Disk cache of icons, one file per URL. Cheap to clone and safe to share between threads.
#[derive(Clone)]
pub struct IconCache {
    dir: PathBuf,
    transport: Arc<dyn Transport>,
    user_agent: String,
    /// Definitive failures (404, not a PNG, too large) of this process, so a missing
    /// icon is not requested again on every repaint.
    failed: Arc<Mutex<HashMap<String, NetError>>>,
}

impl IconCache {
    /// Cache in `dir` (created on first write) on the real network. Uses only
    /// `cfg.user_agent`, `cfg.proxy` and `cfg.timeout`; the session cookie is ignored.
    pub fn new(dir: impl Into<PathBuf>, cfg: &ClientConfig) -> Result<Self, NetError> {
        let transport = Arc::new(UreqTransport::without_redirects(cfg.proxy.as_deref(), cfg.timeout)?);
        Ok(Self::with_transport(dir, transport, &cfg.user_agent))
    }

    /// Cache on a custom transport, which must implement [`Transport::execute_bytes`]
    /// and should not follow redirects.
    pub fn with_transport(dir: impl Into<PathBuf>, transport: Arc<dyn Transport>, user_agent: &str) -> Self {
        let user_agent = if user_agent.is_empty() { DEFAULT_USER_AGENT } else { user_agent };
        Self { dir: dir.into(), transport, user_agent: user_agent.to_string(), failed: Arc::default() }
    }

    /// File that backs an icon. The name is a hash of the URL; the URL's own path is
    /// never used as a file path.
    pub fn path(&self, url_or_path: &str) -> Result<PathBuf, NetError> {
        let url = checked_url(url_or_path)?;
        Ok(self.file(&url))
    }

    fn file(&self, url: &str) -> PathBuf {
        let hash = blake3::hash(url.as_bytes()).to_hex();
        self.dir.join(format!("{}.png", &hash[..32]))
    }

    /// The icon from disk, without touching the network.
    pub fn cached(&self, url_or_path: &str) -> Option<Vec<u8>> {
        let url = checked_url(url_or_path).ok()?;
        fs::read(self.file(&url)).ok().filter(|b| b.starts_with(PNG_SIGNATURE))
    }

    /// PNG bytes of an icon: from disk when cached, otherwise downloaded once and stored.
    ///
    /// Fails with [`NetError::InvalidInput`] for a host outside [`ICON_HOSTS`] and with
    /// [`NetError::Decode`] when the download is larger than [`MAX_ICON_BYTES`] or is
    /// neither a PNG nor a WebP image; nothing is stored in either case. A WebP image is
    /// returned and stored as PNG.
    pub fn get(&self, url_or_path: &str) -> Result<Vec<u8>, NetError> {
        let url = checked_url(url_or_path)?;
        let path = self.file(&url);
        if let Ok(bytes) = fs::read(&path)
            && bytes.starts_with(PNG_SIGNATURE)
        {
            return Ok(bytes);
        }
        if let Some(e) = self.failed.lock().unwrap().get(&url) {
            return Err(e.clone());
        }
        let result = self.download(&url);
        match &result {
            Ok(bytes) => {
                // A failed write must not hide a successful download.
                let _ = self.store(&path, bytes);
            }
            // Remembered: a final answer (not found, not an image). Not: being offline, a rate
            // limit (429) or a server error, which pass.
            Err(e) if !e.is_offline() && e.retry_after().is_none() && !matches!(e, NetError::Http { status: 429 | 500.., .. }) => {
                self.failed.lock().unwrap().insert(url, e.clone());
            }
            Err(_) => {}
        }
        result
    }

    fn download(&self, url: &str) -> Result<Vec<u8>, NetError> {
        // Deliberately no Cookie header: the CDN never sees the session.
        let req = HttpRequest::get(url).header("User-Agent", self.user_agent.clone()).header("Accept", "image/png, image/webp");
        let resp = self.transport.execute_bytes(&req, MAX_ICON_BYTES)?;
        if !(200..300).contains(&resp.status) {
            return Err(NetError::Http { status: resp.status, message: "icon download failed".into() });
        }
        if resp.body.len() as u64 > MAX_ICON_BYTES {
            return Err(NetError::Decode("icon is larger than 1 MB".into()));
        }
        if is_webp(&resp.body) {
            return webp_to_png(&resp.body);
        }
        if !resp.body.starts_with(PNG_SIGNATURE) {
            return Err(NetError::Decode("icon is not a PNG image".into()));
        }
        Ok(resp.body)
    }

    /// Atomic store: write to a unique temp file, then rename.
    fn store(&self, path: &std::path::Path, bytes: &[u8]) -> Result<(), NetError> {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        fs::create_dir_all(&self.dir)?;
        let mut name = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
        name.push(format!(".tmp{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed)));
        let tmp = path.with_file_name(name);
        if let Err(e) = fs::write(&tmp, bytes).and_then(|()| fs::rename(&tmp, path)) {
            let _ = fs::remove_file(&tmp);
            return Err(e.into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::{HttpBytes, HttpResponse};
    use std::collections::VecDeque;

    /// Scripted binary transport that records requests.
    #[derive(Default)]
    struct BinMock {
        bodies: Mutex<VecDeque<(u16, Vec<u8>)>>,
        requests: Mutex<Vec<HttpRequest>>,
    }

    impl BinMock {
        fn push(&self, status: u16, body: &[u8]) {
            self.bodies.lock().unwrap().push_back((status, body.to_vec()));
        }
        fn count(&self) -> usize {
            self.requests.lock().unwrap().len()
        }
    }

    impl Transport for BinMock {
        fn execute(&self, _: &HttpRequest) -> Result<HttpResponse, NetError> {
            panic!("icons must be fetched as bytes");
        }
        fn execute_bytes(&self, req: &HttpRequest, max_bytes: u64) -> Result<HttpBytes, NetError> {
            self.requests.lock().unwrap().push(req.clone());
            let (status, body) =
                self.bodies.lock().unwrap().pop_front().ok_or_else(|| NetError::Offline("no scripted response".into()))?;
            if body.len() as u64 > max_bytes {
                return Err(NetError::Decode("response body too large".into()));
            }
            Ok(HttpBytes { status, headers: Vec::new(), body })
        }
    }

    fn png(extra: usize) -> Vec<u8> {
        let mut v = PNG_SIGNATURE.to_vec();
        v.extend(std::iter::repeat_n(7u8, extra));
        v
    }

    fn cache(dir: &std::path::Path) -> (IconCache, Arc<BinMock>) {
        let mock = Arc::new(BinMock::default());
        (IconCache::with_transport(dir.join("icons"), mock.clone(), ""), mock)
    }

    const PATH: &str = "/gen/image/WzI1LDE0LHsiZiI6IjJESXRlbXMvQ3VycmVuY3kvQ3VycmVuY3lSZXJvbGxNYWdpYyIsInNjYWxlIjoxfV0/6308fc8ca2/CurrencyRerollMagic.png";

    #[test]
    fn resolves_static_paths() {
        assert_eq!(static_icon_url(PATH), format!("https://web.poecdn.com{PATH}"));
        assert_eq!(static_icon_url("gen/image/a.png"), "https://web.poecdn.com/gen/image/a.png");
        assert_eq!(static_icon_url("//web.poecdn.com/a.png"), "https://web.poecdn.com/a.png");
        assert_eq!(static_icon_url("https://poe.ninja/a.png"), "https://poe.ninja/a.png");
    }

    #[test]
    fn downloads_once_then_serves_from_disk() {
        let dir = tempfile::tempdir().unwrap();
        let (cache, mock) = cache(dir.path());
        assert!(cache.cached(PATH).is_none());
        mock.push(200, &png(100));
        assert_eq!(cache.get(PATH).unwrap(), png(100));
        // Same icon by absolute URL: served from disk, the transport has nothing left to give.
        assert_eq!(cache.get(&format!("https://web.poecdn.com{PATH}")).unwrap(), png(100));
        assert_eq!(cache.cached(PATH).unwrap(), png(100));
        assert_eq!(mock.count(), 1);

        let sent = mock.requests.lock().unwrap()[0].clone();
        assert_eq!(sent.url, format!("https://web.poecdn.com{PATH}"));
        assert!(sent.headers.iter().all(|(k, _)| !k.eq_ignore_ascii_case("cookie")));
        assert!(sent.headers.iter().any(|(k, v)| k == "User-Agent" && v == DEFAULT_USER_AGENT));

        // Flat hashed file names; the URL path is not a file path.
        let file = cache.path(PATH).unwrap();
        assert_eq!(file.parent().unwrap(), dir.path().join("icons"));
        let name = file.file_name().unwrap().to_str().unwrap();
        assert!(name.len() == 36 && name.ends_with(".png") && name[..32].bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(fs::read_dir(dir.path().join("icons")).unwrap().count(), 1);
    }

    #[test]
    fn refuses_hosts_outside_the_allow_list() {
        let dir = tempfile::tempdir().unwrap();
        let (cache, mock) = cache(dir.path());
        for bad in [
            "https://evil.example/a.png",
            "http://web.poecdn.com/a.png",
            "https://web.poecdn.com.evil.example/a.png",
            "https://web.poecdn.com@evil.example/a.png",
            "https://evil.example/?https://web.poecdn.com/a.png",
            "https://web.poecdn.com:8443/a.png",
            "https://WEB.poecdn.com.evil.example",
            "file:///etc/passwd",
            "ftp://web.poecdn.com/a.png",
            "https://web.poecdn.com/a b.png",
            "https://web.poecdn.com/a\r\nX: y",
            "//evil.example/a.png",
            "",
        ] {
            assert!(matches!(cache.get(bad), Err(NetError::InvalidInput(_))), "{bad}");
            assert!(cache.path(bad).is_err(), "{bad}");
        }
        assert_eq!(mock.count(), 0);
        for good in ["https://www.pathofexile.com/gen/image/a.png", "https://poe.ninja/images/a.png", "../../etc/passwd"] {
            // A path with `..` is just a CDN path that hashes to a flat file name.
            assert!(cache.path(good).unwrap().starts_with(dir.path().join("icons")), "{good}");
        }
    }

    #[test]
    fn rejects_non_png_and_does_not_store_it() {
        let dir = tempfile::tempdir().unwrap();
        let (cache, mock) = cache(dir.path());
        mock.push(200, b"<html>not an image</html>");
        assert!(matches!(cache.get(PATH), Err(NetError::Decode(_))));
        assert!(!cache.path(PATH).unwrap().exists());
        // Remembered: asking again does not hit the network.
        assert!(matches!(cache.get(PATH), Err(NetError::Decode(_))));
        assert_eq!(mock.count(), 1);
    }

    #[test]
    fn enforces_the_size_cap() {
        let dir = tempfile::tempdir().unwrap();
        let (cache, mock) = cache(dir.path());
        mock.push(200, &png(MAX_ICON_BYTES as usize));
        assert!(matches!(cache.get(PATH), Err(NetError::Decode(_))));
        assert!(!cache.path(PATH).unwrap().exists());
        let other = "/gen/image/other.png";
        mock.push(200, &png(MAX_ICON_BYTES as usize - PNG_SIGNATURE.len()));
        assert_eq!(cache.get(other).unwrap().len() as u64, MAX_ICON_BYTES);
    }

    #[test]
    fn http_errors_and_offline() {
        let dir = tempfile::tempdir().unwrap();
        let (cache, mock) = cache(dir.path());
        mock.push(404, b"");
        assert!(matches!(cache.get(PATH), Err(NetError::Http { status: 404, .. })));
        assert!(matches!(cache.get(PATH), Err(NetError::Http { status: 404, .. })));
        assert_eq!(mock.count(), 1);
        // Redirects are not followed (they could leave the allow-list).
        mock.push(302, b"");
        assert!(matches!(cache.get("/gen/image/moved.png"), Err(NetError::Http { status: 302, .. })));
        // Offline is not remembered: the next call tries again.
        let other = "/gen/image/later.png";
        assert!(cache.get(other).unwrap_err().is_offline());
        mock.push(200, &png(3));
        assert_eq!(cache.get(other).unwrap(), png(3));
    }

    fn webp(w: u32, h: u32) -> Vec<u8> {
        let rgba: Vec<u8> = (0..w * h).flat_map(|i| [i as u8, 40, 200, if i % 2 == 0 { 255 } else { 128 }]).collect();
        let mut out = Vec::new();
        image_webp::WebPEncoder::new(&mut out).encode(&rgba, w, h, image_webp::ColorType::Rgba8).unwrap();
        out
    }

    #[test]
    fn webp_icons_are_kept_as_png() {
        let dir = tempfile::tempdir().unwrap();
        let (cache, mock) = cache(dir.path());
        // Where poe.ninja keeps Path of Exile 2 exchange icons.
        let url = "https://assets.poe.ninja/poe2/items/stackablecurrency/currencymodvalues.webp";
        mock.push(200, &webp(4, 3));
        let png_bytes = cache.get(url).unwrap();
        assert!(png_bytes.starts_with(PNG_SIGNATURE));
        assert_eq!(cache.cached(url).unwrap(), png_bytes);
        assert!(mock.requests.lock().unwrap()[0].headers.iter().any(|(k, v)| k == "Accept" && v.contains("image/webp")));
        // The pixels survive the change of format.
        let mut dec = png::Decoder::new(std::io::Cursor::new(png_bytes)).read_info().unwrap();
        let mut px = vec![0; dec.output_buffer_size().unwrap()];
        let info = dec.next_frame(&mut px).unwrap();
        assert_eq!((info.width, info.height, info.color_type), (4, 3, png::ColorType::Rgba));
        assert_eq!(&px[4..8], &[1, 40, 200, 128]);
        // A huge or broken WebP is refused and not stored.
        mock.push(200, &webp(MAX_ICON_SIDE + 1, 1));
        assert!(matches!(cache.get("https://assets.poe.ninja/big.webp"), Err(NetError::Decode(_))));
        let mut broken = webp(4, 4);
        broken.truncate(20);
        mock.push(200, &broken);
        assert!(matches!(cache.get("https://assets.poe.ninja/broken.webp"), Err(NetError::Decode(_))));
        assert!(!cache.path("https://assets.poe.ninja/broken.webp").unwrap().exists());
    }

    #[test]
    fn a_rate_limit_is_not_remembered() {
        let dir = tempfile::tempdir().unwrap();
        let (cache, mock) = cache(dir.path());
        mock.push(429, b"");
        assert!(matches!(cache.get(PATH), Err(NetError::Http { status: 429, .. })));
        mock.push(200, &png(2));
        assert_eq!(cache.get(PATH).unwrap(), png(2));
        assert_eq!(mock.count(), 2);
    }

    #[test]
    fn a_corrupt_cache_file_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let (cache, mock) = cache(dir.path());
        let file = cache.path(PATH).unwrap();
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, b"garbage").unwrap();
        assert!(cache.cached(PATH).is_none());
        mock.push(200, &png(9));
        assert_eq!(cache.get(PATH).unwrap(), png(9));
        assert_eq!(fs::read(&file).unwrap(), png(9));
    }
}
