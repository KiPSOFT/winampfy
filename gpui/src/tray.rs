//! Native macOS menu-bar status item. No worker thread or polling needed.

#[cfg(target_os = "macos")]
mod macos {
    use std::cell::RefCell;

    use objc2::{AnyThread, MainThreadMarker, rc::Retained, runtime::Sel, sel};
    use objc2_app_kit::{
        NSApplication, NSImage, NSMenu, NSMenuItem, NSSquareStatusItemLength, NSStatusBar,
        NSStatusItem,
    };
    use objc2_foundation::{NSData, NSSize, NSString};

    thread_local! {
        static STATUS_ITEM: RefCell<Option<Retained<NSStatusItem>>> = const { RefCell::new(None) };
    }

    fn append_action(
        main: MainThreadMarker,
        menu: &NSMenu,
        app: &NSApplication,
        title: &str,
        action: Sel,
    ) {
        // The selectors are NSApplication actions taking a sender object.
        let menu_item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                main.alloc(),
                &NSString::from_str(title),
                Some(action),
                &NSString::from_str(""),
            )
        };
        // The shared application outlives the menu.
        unsafe { menu_item.setTarget(Some(app)) };
        menu.addItem(&menu_item);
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
            append_action(main, &menu, &app, "Show Winampfy", sel!(unhide:));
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
            *slot = Some(item);
        });
    }
}

/// Call once from the GPUI application callback (main thread).
pub(crate) fn install() {
    #[cfg(target_os = "macos")]
    macos::install();
}
