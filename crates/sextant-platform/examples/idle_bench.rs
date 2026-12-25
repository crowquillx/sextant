//! Focus backends under load, against fake compositor sockets in a private directory.
//! `idle_bench hypr|sway|tracker`. Counts requests made of the compositor and the watcher thread's CPU.
use sextant_platform::windows::{FocusBackend, FocusTracker, FocusWatcher};
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// (switches, cpu ns) of this process's threads whose name starts with `name`.
fn thread(name: &str) -> (u64, u64) {
    let mut sum = (0, 0);
    for e in std::fs::read_dir("/proc/self/task").unwrap().flatten() {
        let p = e.path();
        if std::fs::read_to_string(p.join("comm")).is_ok_and(|c| c.starts_with(name)) {
            let s = std::fs::read_to_string(p.join("schedstat")).unwrap();
            let v: Vec<u64> = s.split_whitespace().map(|x| x.parse().unwrap()).collect();
            sum = (sum.0 + v[2], sum.1 + v[0]);
        }
    }
    sum
}

fn median(mut v: Vec<f64>) -> (f64, f64, f64) {
    v.sort_by(f64::total_cmp);
    (v[v.len() / 2], v[0], v[v.len() - 1])
}

fn report(what: &str, n: usize, runs: usize, requests: &AtomicU64, bytes: &AtomicU64, name: &str, mut fire: impl FnMut()) {
    let (mut cpu, mut req) = (Vec::new(), Vec::new());
    for _ in 0..runs {
        let (c0, r0) = (thread(name).1, requests.load(Relaxed));
        for _ in 0..n {
            fire();
        }
        // Settled once no request came for 60 ms.
        let mut last = (requests.load(Relaxed), Instant::now());
        while last.1.elapsed() < Duration::from_millis(60) {
            std::thread::sleep(Duration::from_millis(5));
            let now = requests.load(Relaxed);
            if now != last.0 {
                last = (now, Instant::now());
            }
        }
        cpu.push((thread(name).1 - c0) as f64 / 1e3 / n as f64);
        req.push((requests.load(Relaxed) - r0) as f64 / n as f64);
    }
    let (m, lo, hi) = median(cpu);
    println!("{what:<44} {:5.1} requests, {m:7.1} us CPU ({lo:.1}..{hi:.1}) each; n={n}x{runs}; {} KB served", median(req).0, bytes.load(Relaxed) / 1024);
}

fn hypr(dir: &std::path::Path) {
    let d = dir.join("hypr/bench");
    std::fs::create_dir_all(&d).unwrap();
    let (requests, bytes) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
    let ask = UnixListener::bind(d.join(".socket.sock")).unwrap();
    let events = UnixListener::bind(d.join(".socket2.sock")).unwrap();
    let window = r#"{"address":"0x55d0c0ffee","mapped":true,"hidden":false,"at":[1920,0],"size":[2560,1440],"workspace":{"id":2,"name":"2"},"floating":false,"monitor":1,"class":"steam_app_2694490","title":"Path of Exile 2","initialClass":"steam_app_2694490","initialTitle":"Path of Exile 2","pid":4242,"xwayland":true,"pinned":false,"fullscreen":2,"fullscreenClient":2,"grouped":[],"tags":[],"swallowing":"0x0","focusHistoryID":0}"#;
    let one = |id: u8| format!(r#"{{"id":{id},"name":"DP-{id}","description":"Some Monitor Maker Model 27 0001","make":"Some Maker","model":"Model 27","serial":"0001","width":3840,"height":2160,"refreshRate":143.99,"x":{},"y":0,"activeWorkspace":{{"id":1,"name":"1"}},"specialWorkspace":{{"id":0,"name":""}},"reserved":[0,40,0,0],"scale":1.5,"transform":0,"focused":true,"dpmsStatus":true,"vrr":false,"availableModes":[{}]}}"#, 2560 * id as i32, vec![r#""3840x2160@143.99Hz""#; 30].join(","));
    let monitors = format!("[{},{}]", one(0), one(1));
    {
        let (requests, bytes) = (requests.clone(), bytes.clone());
        std::thread::spawn(move || {
            for s in ask.incoming() {
                let mut s = s.unwrap();
                let mut b = [0; 64];
                let n = s.read(&mut b).unwrap();
                requests.fetch_add(1, Relaxed);
                let reply = if &b[..n] == b"j/monitors" { monitors.as_str() } else { window };
                bytes.fetch_add(reply.len() as u64, Relaxed);
                let _ = s.write_all(reply.as_bytes());
            }
        });
    }
    let accepted = std::thread::spawn(move || events.accept().unwrap().0);
    let _w = FocusWatcher::spawn_with(FocusBackend::Hyprland).unwrap();
    let mut out = accepted.join().unwrap();
    let mut send = |t: &str| out.write_all(t.as_bytes()).unwrap();
    let mut i = 0;
    report("title of another window changes", 50, 9, &requests, &bytes, "sextant-focus-h", || {
        i += 1;
        send(&format!("windowtitle>>55d0aaaa\nwindowtitlev2>>55d0aaaa,spinner {i}\n"));
        std::thread::sleep(Duration::from_millis(4));
    });
    report("alt-tab to another workspace", 50, 9, &requests, &bytes, "sextant-focus-h", || {
        send("workspace>>3\nworkspacev2>>3,3\nfocusedmon>>DP-0,3\nfocusedmonv2>>DP-0,3\nactivewindow>>foot,~\nactivewindowv2>>55d0aaaa\n");
        std::thread::sleep(Duration::from_millis(4));
    });
}

fn sway(dir: &std::path::Path) {
    let path = dir.join("sway.sock");
    // SAFETY: no other thread exists yet.
    unsafe { std::env::set_var("SWAYSOCK", &path) };
    let (requests, bytes) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
    let window = |id: usize, focused: bool| serde_json::json!({"id": id, "type": "con", "orientation": "none", "percent": 0.5, "urgent": false, "marks": [], "focused": focused, "layout": "none", "border": "pixel", "current_border_width": 2,
        "rect": {"x": 0, "y": 0, "width": 1280, "height": 1440}, "deco_rect": {"x": 0, "y": 0, "width": 0, "height": 0}, "window_rect": {"x": 2, "y": 2, "width": 1276, "height": 1436}, "geometry": {"x": 0, "y": 0, "width": 1280, "height": 1440},
        "name": format!("window number {id} with a fair title"), "window": null, "nodes": [], "floating_nodes": [], "focus": [], "fullscreen_mode": 0, "sticky": false, "pid": 1000 + id, "app_id": "org.example.app", "visible": true, "max_render_time": 0, "shell": "xdg_shell", "inhibit_idle": false, "idle_inhibitors": {"user": "none", "application": "none"}});
    let workspaces: Vec<_> = (0..6).map(|w| serde_json::json!({"type": "workspace", "id": 1000 + w, "name": w.to_string(), "focused": false, "floating_nodes": [], "nodes": (0..5).map(|n| window(w * 5 + n, w == 5 && n == 4)).collect::<Vec<_>>()})).collect();
    let tree = serde_json::json!({"type": "root", "id": 1, "focused": false, "floating_nodes": [], "nodes": [{"type": "output", "name": "DP-1", "rect": {"x": 0, "y": 0, "width": 2560, "height": 1440}, "focused": false, "floating_nodes": [], "nodes": workspaces}]}).to_string();
    println!("sway tree: 30 windows, {} bytes", tree.len());
    let pack = |kind: u32, body: &str| {
        let mut m = b"i3-ipc".to_vec();
        m.extend((body.len() as u32).to_ne_bytes());
        m.extend(kind.to_ne_bytes());
        m.extend(body.as_bytes());
        m
    };
    let listener = UnixListener::bind(&path).unwrap();
    let subscriber: Arc<Mutex<Option<UnixStream>>> = Arc::default();
    {
        let (requests, bytes, subscriber) = (requests.clone(), bytes.clone(), subscriber.clone());
        let (tree, yes) = (pack(4, &tree), pack(2, r#"{"success":true}"#));
        std::thread::spawn(move || {
            for s in listener.incoming() {
                let mut s = s.unwrap();
                let mut b = [0; 256];
                let _ = s.read(&mut b).unwrap();
                if b[10] == 4 {
                    requests.fetch_add(1, Relaxed);
                    bytes.fetch_add(tree.len() as u64, Relaxed);
                    let _ = s.write_all(&tree);
                } else {
                    s.write_all(&yes).unwrap();
                    *subscriber.lock().unwrap() = Some(s);
                }
            }
        });
    }
    let _w = FocusWatcher::spawn_with(FocusBackend::Sway).unwrap();
    let event = pack(0x8000_0003, &serde_json::json!({"change": "title", "container": window(3, false)}).to_string());
    report("title of another window changes", 50, 9, &requests, &bytes, "sextant-focus-s", || {
        subscriber.lock().unwrap().as_mut().unwrap().write_all(&event).unwrap();
        std::thread::sleep(Duration::from_millis(4));
    });
}

fn main() {
    let dir = tempfile::tempdir().unwrap();
    // SAFETY: no other thread exists yet.
    unsafe {
        std::env::set_var("XDG_RUNTIME_DIR", dir.path());
        std::env::set_var("HYPRLAND_INSTANCE_SIGNATURE", "bench");
        for v in ["WAYLAND_DISPLAY", "WAYLAND_SOCKET", "UMBRIEL_SOCKET", "NIRI_SOCKET", "SWAYSOCK", "I3SOCK", "DISPLAY"] {
            std::env::remove_var(v);
        }
    }
    match std::env::args().nth(1).as_deref() {
        Some("hypr") => hypr(dir.path()),
        Some("sway") => sway(dir.path()),
        Some("tracker") => {
            // No compositor at all: the assumed backend; then what a lookup costs.
            let mut v = Vec::new();
            for _ in 0..21 {
                let t = Instant::now();
                drop(FocusWatcher::spawn().unwrap());
                v.push(t.elapsed().as_secs_f64() * 1e6);
            }
            println!("looking for a backend, none there: {:.0} us (every 20 s)", median(v).0);
            let t = FocusTracker::spawn().unwrap();
            let a = thread("sextant-focus-t");
            std::thread::sleep(Duration::from_secs(5));
            let b = thread("sextant-focus-t");
            println!("tracker without a backend: {} wakeups in 5 s; {:?}", b.0 - a.0, t.status().backend);
        }
        _ => eprintln!("hypr|sway|tracker"),
    }
}
