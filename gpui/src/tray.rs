//! Native macOS menu-bar status item. No worker thread or polling needed.

#[cfg(target_os = "macos")]
mod macos {
    use std::cell::RefCell;

    use objc2::{
        AnyThread, MainThreadMarker, MainThreadOnly, define_class, msg_send,
        rc::Retained,
        runtime::{AnyObject, Sel},
        sel,
    };
    use objc2_app_kit::{
        NSApplication, NSImage, NSMenu, NSMenuItem, NSSquareStatusItemLength, NSStatusBar,
        NSStatusItem, NSWindow,
    };
    use objc2_foundation::{NSData, NSObject, NSSize, NSString};

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        struct StatusActions;

        impl StatusActions {
            #[unsafe(method(showWinampfy:))]
            fn show_winampfy(&self, _sender: Option<&AnyObject>) {
                show_main_window(&NSApplication::sharedApplication(self.mtm()));
            }
        }
    );

    thread_local! {
        // NSMenuItem does not retain its target.
        static STATUS_ITEM: RefCell<Option<(Retained<NSStatusItem>, Retained<StatusActions>)>> =
            const { RefCell::new(None) };
    }

    fn main_window(app: &NSApplication) -> Option<Retained<NSWindow>> {
        let title = NSString::from_str(super::MAIN_WINDOW_TITLE);
        app.windows().iter().find(|window| window.title() == title)
    }

    fn show_main_window(app: &NSApplication) {
        app.unhide(None);
        if let Some(window) = main_window(app) {
            // Unhide alone does not restore a window minimized to the Dock.
            if window.isMiniaturized() {
                window.deminiaturize(None);
            }
            window.makeKeyAndOrderFront(None);
        }
        // Match GPUI activation, including on systems older than macOS 14.
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
    }

    fn append_action(
        main: MainThreadMarker,
        menu: &NSMenu,
        target: &AnyObject,
        title: &str,
        action: Sel,
    ) {
        // Each selector is an AppKit action taking a sender object.
        let menu_item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                main.alloc(),
                &NSString::from_str(title),
                Some(action),
                &NSString::from_str(""),
            )
        };
        // Both targets are retained for the lifetime of the status item.
        unsafe { menu_item.setTarget(Some(target)) };
        menu.addItem(&menu_item);
    }

    pub(super) fn verify_step(step: usize) -> Result<(), &'static str> {
        let main = MainThreadMarker::new().ok_or("not on main thread")?;
        let app = NSApplication::sharedApplication(main);
        let window = main_window(&app).ok_or("main window not found")?;
        match step {
            0 => {
                app.hide(None);
                return Ok(());
            }
            1 if !app.isHidden() => return Err("app did not hide"),
            2 => {
                if app.isHidden() || !window.isVisible() {
                    return Err("Show did not restore the hidden app");
                }
                window.miniaturize(None);
                return Ok(());
            }
            3 if !window.isMiniaturized() => return Err("window did not minimize"),
            4 => {
                return if !app.isHidden() && window.isVisible() && !window.isMiniaturized() {
                    Ok(())
                } else {
                    Err("Show did not restore the minimized window")
                };
            }
            _ => {}
        }
        let menu_item = STATUS_ITEM
            .with_borrow(|slot| slot.as_ref()?.0.menu(main)?.itemAtIndex(0))
            .ok_or("Show menu entry missing")?;
        // Exercise the actual selector and target from the installed menu.
        let sent = unsafe {
            app.sendAction_to_from(
                menu_item.action().ok_or("Show selector missing")?,
                menu_item.target().as_deref(),
                Some(&menu_item),
            )
        };
        if sent {
            Ok(())
        } else {
            Err("AppKit rejected Show menu action")
        }
    }

    pub(super) fn install() {
        let Some(main) = MainThreadMarker::new() else {
            return;
        };

        STATUS_ITEM.with_borrow_mut(|slot| {
            if slot.is_some() {
                return;
            }

            let app = NSApplication::sharedApplication(main);
            let menu = NSMenu::new(main);
            menu.setAutoenablesItems(false);
            let actions: Retained<StatusActions> =
                unsafe { msg_send![main.alloc::<StatusActions>(), init] };
            append_action(main, &menu, &actions, "Show Winampfy", sel!(showWinampfy:));
            append_action(main, &menu, &app, "Hide Winampfy", sel!(hide:));
            menu.addItem(&NSMenuItem::separatorItem(main));
            append_action(main, &menu, &app, "Quit Winampfy", sel!(terminate:));

            let item =
                NSStatusBar::systemStatusBar().statusItemWithLength(NSSquareStatusItemLength);
            item.setMenu(Some(&menu));
            let mut icon = "fallback";
            if let Some(button) = item.button(main) {
                // Standalone brand mark for the portable GitHub build.
                // The 32px raster is displayed at 16pt for Retina menu bars.
                let bytes = include_bytes!("../assets/winampfy-mark.png");
                let data = NSData::with_bytes(bytes);
                if let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) {
                    image.setSize(NSSize::new(16.0, 16.0));
                    image.setTemplate(false);
                    image.setAccessibilityDescription(Some(&NSString::from_str("Winampfy")));
                    button.setImage(Some(&image));
                    if button.image().is_some_and(|image| !image.isTemplate()) {
                        icon = "winampfy";
                    }
                } else {
                    button.setTitle(&NSString::from_str("ϟ"));
                }
            }
            if item.isVisible() && item.button(main).is_some() {
                println!(
                    "gpui_tray_ready entries={} icon={icon}",
                    menu.numberOfItems()
                );
            } else {
                eprintln!("Winampfy menu-bar status item was not visible");
            }
            *slot = Some((item, actions));
        });
    }
}

pub(crate) const MAIN_WINDOW_TITLE: &str = "Winampfy";

/// Call once from the GPUI application callback (main thread).
pub(crate) fn install() {
    #[cfg(target_os = "macos")]
    macos::install();
}

/// Exercise the installed menu action in a temporary demo instance.
#[cfg(target_os = "macos")]
pub(crate) fn smoke(cx: &gpui::App) {
    cx.spawn(async move |cx| {
        for step in 0..5 {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(450))
                .await;
            if let Err(error) = macos::verify_step(step) {
                eprintln!("tray_restore=failed step={step}: {error}");
                std::process::exit(1);
            }
        }
        println!("tray_restore=ok hidden=ok minimized=ok");
        cx.update(|cx| cx.quit());
    })
    .detach();
}
