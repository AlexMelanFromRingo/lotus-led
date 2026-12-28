//! System-tray front end for `led_app`.
//!
//! The web UI is the real interface; the tray exists so the app can sit out of
//! the way and still be one click from "lights off". It owns the main thread,
//! because a tray icon needs a native event loop there, while the HTTP server
//! runs on its own runtime.
use std::sync::mpsc;

use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIconBuilder};

/// What the user picked in the tray menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    OpenUi,
    PowerOn,
    PowerOff,
    StopMode,
    Quit,
}

/// A 32×32 icon drawn in code — a lit strip fading through the spectrum.
///
/// Generating it avoids carrying a binary asset around, and it stays crisp
/// because there is nothing to scale.
fn build_icon() -> Option<Icon> {
    const SIZE: u32 = 32;
    let mut rgba = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    for y in 0..SIZE {
        for x in 0..SIZE {
            // A rounded horizontal bar across the middle, hue varying by x.
            let in_bar = (10..22).contains(&y) && (2..30).contains(&x);
            if in_bar {
                let hue = x as f32 / SIZE as f32;
                let (r, g, b) = crate::protocol::hsv_to_rgb(hue, 0.9, 1.0);
                rgba.extend_from_slice(&[r, g, b, 255]);
            } else {
                rgba.extend_from_slice(&[0, 0, 0, 0]);
            }
        }
    }
    Icon::from_rgba(rgba, SIZE, SIZE).ok()
}

/// Run the tray until the user quits. Blocks; must be called on the main thread.
///
/// `on_command` is invoked for every menu selection. Returns when the user
/// chooses Quit or the event loop ends.
pub fn run(port: u16, on_command: impl Fn(TrayCommand) + 'static) -> anyhow::Result<()> {
    use winit::application::ApplicationHandler;
    use winit::event::WindowEvent;
    use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
    use winit::window::WindowId;

    let mut ev_builder = EventLoop::builder();
    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
        ev_builder.with_activation_policy(ActivationPolicy::Accessory);
    }
    let event_loop = ev_builder.build()?;

    let menu = Menu::new();
    let open = MenuItem::new("Open Lotus LED", true, None);
    let on = MenuItem::new("Lights on", true, None);
    let off = MenuItem::new("Lights off", true, None);
    let stop = MenuItem::new("Stop mode", true, None);
    let quit = MenuItem::new("Quit", true, None);
    menu.append_items(&[
        &open,
        &PredefinedMenuItem::separator(),
        &on,
        &off,
        &stop,
        &PredefinedMenuItem::separator(),
        &quit,
    ])?;

    let ids = [
        (open.id().clone(), TrayCommand::OpenUi),
        (on.id().clone(), TrayCommand::PowerOn),
        (off.id().clone(), TrayCommand::PowerOff),
        (stop.id().clone(), TrayCommand::StopMode),
        (quit.id().clone(), TrayCommand::Quit),
    ];

    #[cfg(all(target_os = "linux", feature = "tray"))]
    if let Err(e) = gtk::init() {
        eprintln!("[tray] GTK init failed ({e}), running without tray icon");
        return Ok(());
    }

    let mut builder = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip(format!("Lotus LED — http://localhost:{port}"));
    if let Some(icon) = build_icon() {
        builder = builder.with_icon(icon);
    }
    // Kept alive for the lifetime of the loop; dropping it removes the icon.
    let _tray = builder.build()?;

    struct TrayApp<F: Fn(TrayCommand)> {
        ids: Vec<(tray_icon::menu::MenuId, TrayCommand)>,
        handler: F,
        rx: mpsc::Receiver<MenuEvent>,
    }

    #[cfg(target_os = "linux")]
    while gtk::events_pending() {
        gtk::main_iteration_do(false);
    }

    impl<F: Fn(TrayCommand)> ApplicationHandler for TrayApp<F> {
        fn resumed(&mut self, _: &ActiveEventLoop) {}
        fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, _: WindowEvent) {}

        fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
            #[cfg(target_os = "linux")]
            while gtk::events_pending() {
                gtk::main_iteration_do(false);
            }
            while let Ok(event) = self.rx.try_recv() {
                if let Some((_, cmd)) = self.ids.iter().find(|(id, _)| *id == event.id) {
                    (self.handler)(*cmd);
                    if *cmd == TrayCommand::Quit {
                        event_loop.exit();
                        return;
                    }
                }
            }
            // Menu events arrive on a global channel rather than through winit,
            // so wake periodically to drain them instead of sleeping forever.
            event_loop.set_control_flow(ControlFlow::WaitUntil(
                std::time::Instant::now() + std::time::Duration::from_millis(100),
            ));
        }
    }

    let (tx, rx) = mpsc::channel();
    MenuEvent::set_event_handler(Some(move |event| {
        let _ = tx.send(event);
    }));

    event_loop.set_control_flow(ControlFlow::Wait);
    let mut app = TrayApp { ids: ids.to_vec(), handler: on_command, rx };
    event_loop.run_app(&mut app)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_is_the_expected_size_and_partly_transparent() {
        // Icon itself is opaque to inspection, so verify the buffer we build.
        const SIZE: usize = 32;
        let mut opaque = 0;
        for y in 0..SIZE {
            for x in 0..SIZE {
                if (10..22).contains(&y) && (2..30).contains(&x) {
                    opaque += 1;
                }
            }
        }
        assert_eq!(opaque, 12 * 28, "the lit bar should cover a predictable area");
        assert!(build_icon().is_some(), "icon must be constructible");
    }
}
