//! The compositor's outputs in logical coordinates, by name, fetched over a
//! short-lived Wayland connection.
//!
//! Used to convert X11 (XWayland) pixel coordinates into the logical
//! coordinates layer-shell surfaces are positioned in.

use std::collections::HashMap;

use wayland_client::backend::ObjectId;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_output, wl_registry};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::xdg::xdg_output::zv1::client::{
    zxdg_output_manager_v1::ZxdgOutputManagerV1,
    zxdg_output_v1::{self, ZxdgOutputV1},
};

use crate::error::{Error, Result};
use crate::windows::Rect;
use crate::wl;

/// One output: its connector name and logical box.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LogicalOutput {
    pub(crate) name: String,
    pub(crate) rect: Rect,
}

#[derive(Default)]
struct Info {
    name: Option<String>,
    position: (i32, i32),
    mode: (i32, i32),
    scale: i32,
    rotated: bool,
    logical_position: Option<(i32, i32)>,
    logical_size: Option<(i32, i32)>,
}

impl Info {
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
struct State {
    outputs: HashMap<ObjectId, Info>,
    order: Vec<ObjectId>,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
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
            } if flags.contains(wl_output::Mode::Current) => info.mode = (width, height),
            wl_output::Event::Scale { factor } => info.scale = factor,
            wl_output::Event::Name { name } => info.name = Some(name),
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

/// Lists the compositor's outputs with their logical boxes. Outputs whose
/// name or size the compositor does not report are left out.
pub(crate) fn logical_outputs() -> Result<Vec<LogicalOutput>> {
    let conn = wl::connect()?;
    let (globals, mut queue) = registry_queue_init::<State>(&conn).map_err(Error::wl)?;
    let qh = queue.handle();
    let manager: Option<ZxdgOutputManagerV1> = globals.bind(&qh, 1..=3, ()).ok();
    let mut state = State::default();
    let found: Vec<(u32, u32)> = globals.contents().with_list(|list| {
        list.iter()
            .filter(|g| g.interface == wl_output::WlOutput::interface().name)
            .map(|g| (g.name, g.version))
            .collect()
    });
    for (name, version) in found {
        let output =
            globals
                .registry()
                .bind::<wl_output::WlOutput, _, _>(name, version.min(4), &qh, ());
        if let Some(manager) = &manager {
            manager.get_xdg_output(&output, &qh, output.id());
        }
        state.order.push(output.id());
        state.outputs.insert(
            output.id(),
            Info {
                scale: 1,
                ..Info::default()
            },
        );
    }
    queue.roundtrip(&mut state).map_err(Error::wl)?;
    queue.roundtrip(&mut state).map_err(Error::wl)?;
    Ok(state
        .order
        .iter()
        .filter_map(|id| state.outputs.get(id))
        .filter_map(|info| {
            Some(LogicalOutput {
                name: info.name.clone()?,
                rect: info.rect()?,
            })
        })
        .collect())
}
