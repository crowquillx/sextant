//! Focus tracking through `wlr-foreign-toplevel-management-unstable-v1`.
//!
//! The protocol reports title, app id, outputs and the `activated` and
//! `fullscreen` states, but no geometry and no process id. The geometry of a
//! fullscreen window is taken to be its output's box (from `xdg-output`
//! where available, else derived from `wl_output`).

use std::collections::HashMap;

use wayland_client::backend::ObjectId;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_output, wl_registry};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop, event_created_child,
};
use wayland_protocols::xdg::xdg_output::zv1::client::{
    zxdg_output_manager_v1::ZxdgOutputManagerV1,
    zxdg_output_v1::{self, ZxdgOutputV1},
};
use wayland_protocols_wlr::foreign_toplevel::v1::client::{
    zwlr_foreign_toplevel_handle_v1::{self, ZwlrForeignToplevelHandleV1},
    zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1},
};

use crate::error::{Error, Result};
use crate::windows::{Emitter, Rect, Running, WindowInfo, spawn_thread};
use crate::wl;

const STATE_ACTIVATED: u32 = 2;
const STATE_FULLSCREEN: u32 = 3;

#[derive(Default)]
struct OutputInfo {
    name: Option<String>,
    position: (i32, i32),
    mode: (i32, i32),
    scale: i32,
    rotated: bool,
    /// Exact logical box from xdg-output, when the compositor has it.
    logical_position: Option<(i32, i32)>,
    logical_size: Option<(i32, i32)>,
}

impl OutputInfo {
    fn rect(&self) -> Option<Rect> {
        let (x, y) = self.logical_position.unwrap_or(self.position);
        let (width, height) = match self.logical_size {
            Some(size) => size,
            None => {
                let scale = self.scale.max(1);
                let (w, h) = (self.mode.0 / scale, self.mode.1 / scale);
                if self.rotated { (h, w) } else { (w, h) }
            }
        };
        (width > 0 && height > 0).then_some(Rect {
            x,
            y,
            width,
            height,
        })
    }
}

#[derive(Default)]
struct Toplevel {
    title: String,
    app_id: String,
    outputs: Vec<ObjectId>,
    activated: bool,
    fullscreen: bool,
    /// Order in which toplevels were last activated; the highest wins.
    activation: u64,
}

struct State {
    emitter: Emitter,
    outputs: HashMap<ObjectId, OutputInfo>,
    xdg_manager: Option<ZxdgOutputManagerV1>,
    toplevels: HashMap<ObjectId, Toplevel>,
    activations: u64,
    finished: bool,
    ready: bool,
}

impl State {
    fn add_output(&mut self, output: wl_output::WlOutput, qh: &QueueHandle<State>) {
        if let Some(manager) = &self.xdg_manager {
            manager.get_xdg_output(&output, qh, output.id());
        }
        self.outputs.insert(
            output.id(),
            OutputInfo {
                scale: 1,
                ..OutputInfo::default()
            },
        );
    }

    fn focused(&self) -> Option<WindowInfo> {
        let (id, toplevel) = self
            .toplevels
            .iter()
            .filter(|(_, t)| t.activated)
            .max_by_key(|(_, t)| t.activation)?;
        let output = toplevel.outputs.iter().find_map(|id| self.outputs.get(id));
        let output_geometry = output.and_then(OutputInfo::rect);
        Some(WindowInfo {
            id: Some(id.protocol_id().to_string()),
            app_id: toplevel.app_id.clone(),
            title: toplevel.title.clone(),
            pid: None,
            geometry: if toplevel.fullscreen {
                output_geometry
            } else {
                None
            },
            output: output.and_then(|o| o.name.clone()),
            output_geometry,
            fullscreen: toplevel.fullscreen,
            windowed_fullscreen: false,
            dpi: None,
            xwayland: None,
        })
    }

    fn report(&mut self) {
        if self.ready {
            let focused = self.focused();
            self.emitter.focus(focused);
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        // Outputs plugged in after start-up.
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
            && interface == wl_output::WlOutput::interface().name
        {
            let output = registry.bind::<wl_output::WlOutput, _, _>(name, version.min(4), qh, ());
            state.add_output(output, qh);
        }
    }
}

impl Dispatch<wl_output::WlOutput, ()> for State {
    fn event(
        state: &mut Self,
        output: &wl_output::WlOutput,
        event: wl_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(info) = state.outputs.get_mut(&output.id()) else {
            return;
        };
        match event {
            wl_output::Event::Geometry {
                x, y, transform, ..
            } => {
                info.position = (x, y);
                info.rotated = matches!(
                    transform,
                    WEnum::Value(
                        wl_output::Transform::_90
                            | wl_output::Transform::_270
                            | wl_output::Transform::Flipped90
                            | wl_output::Transform::Flipped270
                    )
                );
            }
            wl_output::Event::Mode {
                flags: WEnum::Value(flags),
                width,
                height,
                ..
            } if flags.contains(wl_output::Mode::Current) => {
                info.mode = (width, height);
            }
            wl_output::Event::Scale { factor } => info.scale = factor,
            wl_output::Event::Name { name } => info.name = Some(name),
            wl_output::Event::Done => state.report(),
            _ => {}
        }
    }
}

impl Dispatch<ZxdgOutputV1, ObjectId> for State {
    fn event(
        state: &mut Self,
        _: &ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        output: &ObjectId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(info) = state.outputs.get_mut(output) else {
            return;
        };
        match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => info.logical_position = Some((x, y)),
            zxdg_output_v1::Event::LogicalSize { width, height } => {
                info.logical_size = Some((width, height))
            }
            zxdg_output_v1::Event::Name { name } => {
                info.name.get_or_insert(name);
            }
            _ => {}
        }
    }
}

delegate_noop!(State: ignore ZxdgOutputManagerV1);

impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ZwlrForeignToplevelManagerV1,
        event: zwlr_foreign_toplevel_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_foreign_toplevel_manager_v1::Event::Toplevel { toplevel } => {
                state.toplevels.insert(toplevel.id(), Toplevel::default());
            }
            zwlr_foreign_toplevel_manager_v1::Event::Finished => state.finished = true,
            _ => {}
        }
    }

    event_created_child!(State, ZwlrForeignToplevelManagerV1, [
        zwlr_foreign_toplevel_manager_v1::EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ZwlrForeignToplevelHandleV1, ()> for State {
    fn event(
        state: &mut Self,
        handle: &ZwlrForeignToplevelHandleV1,
        event: zwlr_foreign_toplevel_handle_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_foreign_toplevel_handle_v1::Event;
        if let Event::Closed = event {
            state.toplevels.remove(&handle.id());
            handle.destroy();
            state.report();
            return;
        }
        let Some(toplevel) = state.toplevels.get_mut(&handle.id()) else {
            return;
        };
        match event {
            Event::Title { title } => toplevel.title = title,
            Event::AppId { app_id } => toplevel.app_id = app_id,
            Event::OutputEnter { output } => {
                if !toplevel.outputs.contains(&output.id()) {
                    toplevel.outputs.push(output.id());
                }
            }
            Event::OutputLeave { output } => toplevel.outputs.retain(|id| *id != output.id()),
            Event::State { state: raw } => {
                let flags: Vec<u32> = raw
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|c| u32::from_ne_bytes(*c))
                    .collect();
                let activated = flags.contains(&STATE_ACTIVATED);
                if activated && !toplevel.activated {
                    state.activations += 1;
                    toplevel.activation = state.activations;
                }
                toplevel.activated = activated;
                toplevel.fullscreen = flags.contains(&STATE_FULLSCREEN);
            }
            Event::Done => state.report(),
            _ => {}
        }
    }
}

pub(crate) fn start(emitter: Emitter) -> Result<Running> {
    let conn = wl::connect()?;
    let (globals, mut queue): (_, EventQueue<State>) =
        registry_queue_init(&conn).map_err(Error::wl)?;
    let qh = queue.handle();
    if !wl::has_global(&globals, ZwlrForeignToplevelManagerV1::interface().name) {
        return Err(Error::unsupported(
            "zwlr_foreign_toplevel_manager_v1",
            "the compositor does not offer wlr-foreign-toplevel-management (GNOME and KDE do not)",
        ));
    }
    let mut state = State {
        emitter,
        outputs: HashMap::new(),
        xdg_manager: globals.bind(&qh, 1..=3, ()).ok(),
        toplevels: HashMap::new(),
        activations: 0,
        finished: false,
        ready: false,
    };
    // Outputs must be bound before the manager: `output_enter` is only sent
    // for outputs this client already knows.
    let outputs: Vec<(u32, u32)> = globals.contents().with_list(|list| {
        list.iter()
            .filter(|g| g.interface == wl_output::WlOutput::interface().name)
            .map(|g| (g.name, g.version))
            .collect()
    });
    for (name, version) in outputs {
        let output =
            globals
                .registry()
                .bind::<wl_output::WlOutput, _, _>(name, version.min(4), &qh, ());
        state.add_output(output, &qh);
    }
    queue.roundtrip(&mut state).map_err(Error::wl)?;
    let manager: ZwlrForeignToplevelManagerV1 = globals.bind(&qh, 1..=3, ()).map_err(Error::wl)?;
    // Two round-trips: the first delivers the toplevel handles, the second their properties.
    queue.roundtrip(&mut state).map_err(Error::wl)?;
    queue.roundtrip(&mut state).map_err(Error::wl)?;

    let (wake_read, wake_write) = wl::waker()?;
    let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
    let thread = spawn_thread("wlr", move || {
        state.ready = true;
        state.report();
        loop {
            if let Err(err) = wl::pump(&conn, &mut queue, &mut state, &[wake_read.fd()], None) {
                return state.emitter.lost(err.to_string());
            }
            if stop_rx.try_recv().is_ok() {
                manager.stop();
                let _ = conn.flush();
                return;
            }
            if state.finished {
                return state
                    .emitter
                    .lost("the compositor closed the foreign-toplevel manager");
            }
        }
    })?;
    Ok(Running::new(
        thread,
        Box::new(move || {
            let _ = stop_tx.send(());
            wake_write.wake();
        }),
    ))
}
