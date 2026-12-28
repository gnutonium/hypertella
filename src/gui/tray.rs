//! XEmbed notification area. Hide only while the panel hosts our icon.
use super::widgets::mark;
use anyhow::{Result, ensure};
use eframe::egui::{Context, ViewportCommand};
use x11rb::{
    connection::Connection,
    protocol::{Event, xproto::*},
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
};

pub struct Tray {
    conn: RustConnection,
    icon: Window,
    gc: Gcontext,
    docked: bool,
    hidden: bool,
    minimized: bool,
}

impl Tray {
    pub fn new() -> Option<Self> {
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            return None;
        }
        Self::connect().ok()
    }
    fn connect() -> Result<Self> {
        let (conn, index) = x11rb::connect(None)?;
        let screen = &conn.setup().roots[index];
        let atom = |name: &str| -> Result<_> {
            Ok(conn.intern_atom(false, name.as_bytes())?.reply()?.atom)
        };
        let selection = atom(&format!("_NET_SYSTEM_TRAY_S{index}"))?;
        let owner = conn.get_selection_owner(selection)?.reply()?.owner;
        ensure!(owner != 0, "No tray");
        let icon = conn.generate_id()?;
        let events = EventMask::BUTTON_PRESS | EventMask::EXPOSURE | EventMask::STRUCTURE_NOTIFY;
        conn.create_window(
            screen.root_depth,
            icon,
            screen.root,
            0,
            0,
            24,
            24,
            0,
            WindowClass::INPUT_OUTPUT,
            screen.root_visual,
            &CreateWindowAux::new()
                .background_pixel(0x006f68)
                .event_mask(events),
        )?;
        let info = atom("_XEMBED_INFO")?;
        conn.change_property32(PropMode::REPLACE, icon, info, info, &[0, 1])?;
        conn.change_property8(
            PropMode::REPLACE,
            icon,
            AtomEnum::WM_NAME,
            AtomEnum::STRING,
            b"Hypertella",
        )?;
        let gc = conn.generate_id()?;
        conn.create_gc(gc, icon, &CreateGCAux::new().foreground(screen.white_pixel))?;
        let event = ClientMessageEvent::new(
            32,
            owner,
            atom("_NET_SYSTEM_TRAY_OPCODE")?,
            [0, 0, icon, 0, 0],
        );
        conn.send_event(false, owner, EventMask::NO_EVENT, event)?;
        conn.flush()?;
        Ok(Self {
            conn,
            icon,
            gc,
            docked: false,
            hidden: false,
            minimized: false,
        })
    }
    pub fn docked(&self) -> bool {
        self.docked
    }
    pub fn restore(&mut self, ctx: &Context) {
        if self.hidden {
            ctx.send_viewport_cmd(ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(ViewportCommand::Focus);
            self.hidden = false;
        }
    }
    pub fn toggle(&mut self, ctx: &Context) {
        if self.hidden {
            self.restore(ctx);
        } else if self.docked {
            self.hidden = true;
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
        }
    }
    pub fn poll(&mut self, ctx: &Context) -> Result<()> {
        while let Some(event) = self.conn.poll_for_event()? {
            match event {
                Event::Expose(_) => {
                    let size = self.conn.get_geometry(self.icon)?.reply()?;
                    let w = size.width.min(128);
                    let h = size.height.min(128);
                    let mut points = Vec::new();
                    for y in 0..h {
                        for x in 0..w {
                            if mark((32 * x / w).into(), (32 * y / h).into()) {
                                points.push(Point {
                                    x: x as i16,
                                    y: y as i16,
                                });
                            }
                        }
                    }
                    self.conn
                        .poly_point(CoordMode::ORIGIN, self.icon, self.gc, &points)?;
                    self.conn.flush()?;
                }
                Event::MapNotify(_) => self.docked = true,
                Event::UnmapNotify(_) => {
                    self.docked = false;
                    self.restore(ctx);
                }
                Event::ButtonPress(e) if e.detail == 1 => self.toggle(ctx),
                Event::DestroyNotify(_) | Event::Error(_) => anyhow::bail!("Tray gone"),
                _ => {}
            }
        }
        let minimized = ctx.input(|i| i.viewport().minimized == Some(true));
        if minimized && !self.minimized && !self.hidden && self.docked {
            self.toggle(ctx);
        }
        self.minimized = minimized;
        Ok(())
    }
}
