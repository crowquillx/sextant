//! Focus tracking through Umbriel's `windows` and `outputs` event streams.

use std::net::Shutdown;

use crate::error::{Error, Result};
use crate::umbriel::{EventFamily, Output, UmbrielClient, UmbrielEvent, Window};
use crate::windows::{Emitter, Rect, Running, WindowInfo, spawn_thread};

/// Picks the window that has keyboard focus out of a `windows` snapshot.
///
/// `active` is Umbriel's seat-global activation flag (`focused` is only the
/// workspace-local remembered focus).
pub(crate) fn focused(windows: &[Window], outputs: &[Output]) -> Option<WindowInfo> {
    let window = windows
        .iter()
        .find(|w| w.active && w.visible)
        .or_else(|| windows.iter().find(|w| w.active))?;
    let output = outputs.iter().find(|o| o.name == window.output);
    Some(WindowInfo {
        id: Some(window.id.clone()).filter(|id| !id.is_empty()),
        app_id: window.app_id.clone(),
        title: window.title.clone(),
        pid: u32::try_from(window.pid).ok().filter(|pid| *pid > 0),
        geometry: Some(Rect {
            x: window.x,
            y: window.y,
            width: window.w,
            height: window.h,
        }),
        output: Some(window.output.clone()).filter(|name| !name.is_empty()),
        output_geometry: output.map(|o| Rect {
            x: o.position.x,
            y: o.position.y,
            width: o.logical_size.width,
            height: o.logical_size.height,
        }),
        fullscreen: window.fullscreen,
        windowed_fullscreen: window.windowed_fullscreen,
        dpi: None,
        xwayland: Some(window.xwayland),
    })
}

pub(crate) fn start(emitter: Emitter) -> Result<Running> {
    let client = UmbrielClient::detect().ok_or_else(|| {
        Error::unsupported(
            "Umbriel IPC",
            "no Umbriel socket (UMBRIEL_SOCKET unset and no umbriel-*.sock)",
        )
    })?;
    start_with(client, emitter)
}

pub(crate) fn start_with(client: UmbrielClient, mut emitter: Emitter) -> Result<Running> {
    let mut subscription = client.subscribe(&[EventFamily::Windows, EventFamily::Outputs])?;
    let stream = subscription.try_clone_stream()?;
    let thread = spawn_thread("umbriel", move || {
        let mut windows: Option<Vec<Window>> = None;
        let mut outputs: Vec<Output> = Vec::new();
        loop {
            match subscription.next_event() {
                Ok(Some(UmbrielEvent::Windows(snapshot))) => windows = Some(snapshot),
                Ok(Some(UmbrielEvent::Outputs(snapshot))) => outputs = snapshot,
                Ok(Some(_)) => continue,
                Ok(None) => return emitter.lost("Umbriel closed the event stream"),
                Err(err) => return emitter.lost(err.to_string()),
            }
            if let Some(windows) = &windows {
                emitter.focus(focused(windows, &outputs));
            }
        }
    })?;
    Ok(Running::new(
        thread,
        Box::new(move || {
            let _ = stream.shutdown(Shutdown::Both);
        }),
    ))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use crate::umbriel::testing::FakeUmbriel;
    use crate::windows::{FocusBackend, FocusEvent, FocusWatcher, Game, Rect};

    fn next(watcher: &FocusWatcher) -> FocusEvent {
        watcher
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .expect("a focus event")
    }

    #[test]
    fn follows_focus_from_event_stream() {
        let fake = FakeUmbriel::start();
        let watcher = FocusWatcher::spawn_umbriel(fake.client()).unwrap();
        assert_eq!(watcher.backend(), FocusBackend::Umbriel);

        // The first snapshot arrives before the outputs do, so the output box
        // is filled in by a second event.
        let FocusEvent::Changed(Some(first)) = next(&watcher) else {
            panic!("expected a window")
        };
        assert_eq!(first.game(), Some(Game::Poe2));
        assert_eq!(
            first.geometry,
            Some(Rect {
                x: 1920,
                y: 0,
                width: 2560,
                height: 1440
            })
        );
        assert_eq!(first.output_geometry, None);
        let FocusEvent::Changed(Some(window)) = next(&watcher) else {
            panic!("expected a window")
        };
        assert_eq!(window.output.as_deref(), Some("DP-2"));
        assert_eq!(
            window.output_geometry,
            Some(Rect {
                x: 1920,
                y: 0,
                width: 2560,
                height: 1440
            })
        );
        assert_eq!(
            window.geometry_on_output(),
            Some(Rect {
                x: 0,
                y: 0,
                width: 2560,
                height: 1440
            })
        );
        assert_eq!(
            (window.pid, window.fullscreen, window.xwayland),
            (Some(48211), true, Some(true))
        );
        assert_eq!(watcher.current(), Some(window));

        // Focus moves to a terminal whose X11 pid is unknown.
        let terminal = r#"{"event":"windows","data":[{"id":"t","active":true,"visible":true,"app_id":"kitty","title":"~","pid":-1,"output":"DP-1","x":8,"y":44,"w":1904,"h":1028}]}"#;
        fake.push.send(Some(terminal.into())).unwrap();
        let FocusEvent::Changed(Some(window)) = next(&watcher) else {
            panic!("expected a window")
        };
        assert_eq!(
            (window.app_id.as_str(), window.pid, window.game()),
            ("kitty", None, None)
        );
        assert_eq!(
            window.geometry_on_output(),
            Some(Rect {
                x: 8,
                y: 44,
                width: 1904,
                height: 1028
            })
        );

        // An identical snapshot is not reported again; an empty one is.
        fake.push.send(Some(terminal.into())).unwrap();
        fake.push
            .send(Some(r#"{"event":"windows","data":[]}"#.into()))
            .unwrap();
        assert_eq!(next(&watcher), FocusEvent::Changed(None));

        // Umbriel going away ends the stream.
        fake.push.send(None).unwrap();
        assert!(matches!(next(&watcher), FocusEvent::Lost(_)));
    }

    #[test]
    fn dropping_the_watcher_stops_its_thread() {
        let fake = FakeUmbriel::start();
        let watcher = FocusWatcher::spawn_umbriel(fake.client()).unwrap();
        let _ = next(&watcher);
        drop(watcher); // Joins the thread; would hang if shutdown did not unblock it.
    }
}
