//! XEmbed notification area. Hide only while the panel hosts our icon.
use super::brand;
use anyhow::{Result, ensure};
use eframe::egui::{Context, ViewportCommand};
use std::time::{Duration, Instant};
use x11rb::{
    connection::Connection,
    image::{Image, PixelLayout},
    protocol::{Event, xproto::*},
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
};

pub struct Tray {
    window: Window,
    panel: Option<Panel>,
    retry: Instant,
    minimized: bool,
}

impl Tray {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Option<Self> {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let window = match cc.window_handle().ok()?.as_raw() {
            RawWindowHandle::Xlib(h) => h.window.try_into().ok()?,
            RawWindowHandle::Xcb(h) => h.window.get(),
            _ => return None,
        };
        Some(Self {
            window,
            panel: None,
            retry: Instant::now(),
            minimized: false,
        })
    }
    pub fn poll(&mut self, ctx: &Context) {
        let minimized = ctx.input(|i| i.viewport().minimized == Some(true));
        let just_minimized = minimized && !self.minimized;
        self.minimized = minimized;
        if self.panel.is_none() && Instant::now() >= self.retry {
            self.retry = Instant::now() + Duration::from_secs(3);
            self.panel = Panel::connect().ok();
        }
        if let Some(panel) = &mut self.panel
            && panel.poll(ctx, self.window, just_minimized).is_err()
        {
            panel.restore(ctx);
            self.panel = None;
        }
    }
}

struct Panel {
    selection: Atom,
    owner: Window,
    conn: RustConnection,
    icon: Window,
    gc: Gcontext,
    layout: PixelLayout,
    docked: bool,
    hidden: bool,
    root: Window,
    visible: bool,
    next_check: Instant,
}

impl Panel {
    fn connect() -> Result<Self> {
        let (conn, index) = x11rb::connect(None)?;
        let screen = &conn.setup().roots[index];
        let atom = |name: &str| -> Result<_> {
            Ok(conn.intern_atom(false, name.as_bytes())?.reply()?.atom)
        };
        let root = screen.root;
        let selection = atom(&format!("_NET_SYSTEM_TRAY_S{index}"))?;
        let owner = conn.get_selection_owner(selection)?.reply()?.owner;
        ensure!(owner != 0, "No tray");
        let visual = screen
            .allowed_depths
            .iter()
            .flat_map(|d| &d.visuals)
            .find(|v| v.visual_id == screen.root_visual)
            .ok_or_else(|| anyhow::anyhow!("Missing X11 root visual"))?;
        let layout = PixelLayout::from_visual_type(*visual)?;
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
                .background_pixel(pixel(layout, brand::PAPER.to_array()))
                .event_mask(events),
        )?;
        // GtkSocket uses these hints when allocating space for an embedded icon.
        x11rb::properties::WmSizeHints {
            min_size: Some((24, 24)),
            max_size: Some((24, 24)),
            ..Default::default()
        }
        .set_normal_hints(&conn, icon)?;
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
        conn.create_gc(gc, icon, &CreateGCAux::new())?;
        let event = ClientMessageEvent::new(
            32,
            owner,
            atom("_NET_SYSTEM_TRAY_OPCODE")?,
            [0, 0, icon, 0, 0],
        );
        conn.send_event(false, owner, EventMask::NO_EVENT, event)?;
        conn.flush()?;
        Ok(Self {
            selection,
            owner,
            conn,
            icon,
            gc,
            layout,
            docked: false,
            hidden: false,
            root,
            visible: false,
            next_check: Instant::now(),
        })
    }
    fn docked(&self) -> bool {
        self.docked && self.visible
    }
    fn draw(&self) -> Result<()> {
        let size = self.conn.get_geometry(self.icon)?.reply()?;
        let side = size.width.min(size.height).min(128);
        let mut image = Image::allocate_native(side, side, size.depth, self.conn.setup())?;
        let icon = brand::icon(side);
        for (i, &rgba) in icon.rgba.as_chunks::<4>().0.iter().enumerate() {
            let i = i as u16;
            image.put_pixel(i % side, i / side, pixel(self.layout, rgba));
        }
        let x = ((size.width - side) / 2) as i16;
        let y = ((size.height - side) / 2) as i16;
        image.put(&self.conn, self.icon, self.gc, x, y)?;
        self.conn.flush()?;
        Ok(())
    }
    // XFCE can keep an embedded tray icon mapped far outside the screen.
    fn accessible(&self) -> Result<bool> {
        let attrs = self.conn.get_window_attributes(self.icon)?;
        let position = self
            .conn
            .translate_coordinates(self.icon, self.root, 0, 0)?;
        let screen = self.conn.get_geometry(self.root)?;
        let pos = position.reply()?;
        let root = screen.reply()?;
        Ok(attrs.reply()?.map_state == MapState::VIEWABLE
            && pos.same_screen
            && (0..i32::from(root.width)).contains(&i32::from(pos.dst_x))
            && (0..i32::from(root.height)).contains(&i32::from(pos.dst_y)))
    }
    fn restore(&mut self, ctx: &Context) {
        if self.hidden {
            self.show(ctx);
        }
    }
    fn show(&mut self, ctx: &Context) {
        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(ViewportCommand::Focus);
        self.hidden = false;
    }
    fn toggle(&mut self, ctx: &Context) {
        if self.hidden || ctx.input(|i| i.viewport().minimized == Some(true)) {
            self.show(ctx);
        } else if self.docked() && self.accessible().unwrap_or(false) {
            self.hidden = true;
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
        }
    }
    fn poll(&mut self, ctx: &Context, window: Window, just_minimized: bool) -> Result<()> {
        let mut clicked = false;
        while let Some(event) = self.conn.poll_for_event()? {
            match event {
                Event::Expose(e) if e.count == 0 => self.draw()?,
                Event::MapNotify(_) => {
                    self.docked = true;
                    self.next_check = Instant::now();
                }
                Event::UnmapNotify(_) => {
                    self.docked = false;
                    self.restore(ctx);
                }
                Event::ButtonPress(e) if e.detail == 1 => {
                    clicked = true;
                    self.toggle(ctx);
                }
                Event::ReparentNotify(e) if e.parent == self.root => anyhow::bail!("Tray removed"),
                Event::DestroyNotify(_) | Event::Error(_) => anyhow::bail!("Tray gone"),
                _ => {}
            }
        }
        if Instant::now() >= self.next_check {
            self.next_check = Instant::now() + Duration::from_secs(1);
            ensure!(
                self.conn
                    .get_selection_owner(self.selection)?
                    .reply()?
                    .owner
                    == self.owner,
                "Tray changed"
            );
            self.visible = self.docked && self.accessible()?;
            if !self.visible {
                self.restore(ctx);
            }
        }
        if just_minimized && !clicked && !self.hidden && self.docked() && self.accessible()? {
            // The WM already unmapped the iconified window. A second unmap
            // alone cannot withdraw its taskbar entry (ICCCM 4.1.4).
            self.conn
                .send_event(
                    false,
                    self.root,
                    EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
                    UnmapNotifyEvent {
                        response_type: UNMAP_NOTIFY_EVENT,
                        sequence: 0,
                        event: self.root,
                        window,
                        from_configure: false,
                    },
                )?
                .check()?;
            self.hidden = true;
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
        }
        Ok(())
    }
}

fn pixel(layout: PixelLayout, rgba: [u8; 4]) -> u32 {
    let [r, g, b, _] = rgba.map(|v| u16::from(v) * 257);
    layout.encode((r, g, b))
}
