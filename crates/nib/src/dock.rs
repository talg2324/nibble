//! macOS: the Dock icon's right-click menu lists the recent folders (recent.rs); picking one opens
//! a new nibble window there, like VS Code's.
//!
//! winit owns the application delegate and has no hook for the Dock menu. AppKit asks the
//! delegate `applicationDockMenu:` each time the menu opens, if it answers that, so `install`
//! gives winit's delegate class that one method (and the action the items call) at run time.
//! The list is read fresh each time: folders other windows opened show too.

#[cfg(target_os = "macos")]
mod mac {
    use crate::recent::{self, Entry};
    use objc2::ffi::class_addMethod;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
    use objc2::{sel, MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{NSApplication, NSMenu, NSMenuItem};
    use objc2_foundation::NSString;
    use std::cell::RefCell;

    thread_local! {
        /// What the open menu's items stand for, by tag.
        static SHOWN: RefCell<Vec<Entry>> = const { RefCell::new(Vec::new()) };
    }

    /// Menu titles: the folder's name, and where it is when two share a name.
    fn titles(list: &[Entry]) -> Vec<String> {
        list.iter()
            .map(|e| {
                let name = e.name();
                if list.iter().filter(|o| o.name() == name).count() > 1 {
                    format!("{name} — {}", e.place())
                } else {
                    name
                }
            })
            .collect()
    }

    unsafe extern "C-unwind" fn dock_menu(this: *mut AnyObject, _cmd: Sel, _app: *mut AnyObject) -> *mut NSMenu {
        let built = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mtm = MainThreadMarker::new()?;
            let list = recent::others();
            if list.is_empty() {
                return None;
            }
            let menu = NSMenu::new(mtm);
            for (i, (e, title)) in list.iter().zip(titles(&list)).enumerate() {
                let item = unsafe {
                    NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(mtm), &NSString::from_str(&title), Some(sel!(nibOpenRecent:)), &NSString::new())
                };
                // SAFETY: the delegate lives as long as the application.
                unsafe { item.setTarget(this.as_ref()) };
                item.setTag(i as isize);
                item.setToolTip(Some(&NSString::from_str(&e.place())));
                menu.addItem(&item);
            }
            SHOWN.with(|s| *s.borrow_mut() = list);
            Some(menu)
        }));
        match built {
            Ok(Some(menu)) => Retained::autorelease_return(menu),
            _ => std::ptr::null_mut(),
        }
    }

    unsafe extern "C-unwind" fn open_recent(_this: *mut AnyObject, _cmd: Sel, sender: *mut AnyObject) {
        // SAFETY: AppKit calls the action with the menu item that was picked.
        let Some(item) = (unsafe { sender.cast::<NSMenuItem>().as_ref() }) else { return };
        let tag = item.tag();
        let _ = std::panic::catch_unwind(|| {
            let Some(e) = SHOWN.with(|s| s.borrow().get(tag as usize).cloned()) else { return };
            crate::control::log("window", &format!("dock: new window: {}", e.args().join(" ")));
            if let Err(err) = crate::app::spawn_window(&e.args()) {
                crate::control::log("warn", &format!("dock: couldn't open {}: {err}", e.place()));
            }
        });
    }

    pub fn install() {
        let Some(mtm) = MainThreadMarker::new() else { return };
        let Some(delegate) = NSApplication::sharedApplication(mtm).delegate() else {
            crate::control::log("warn", "dock: no application delegate; no recent folders in the Dock menu");
            return;
        };
        let obj: &AnyObject = delegate.as_ref();
        let cls: &AnyClass = obj.class();
        type MenuFn = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject) -> *mut NSMenu;
        type OpenFn = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject);
        // SAFETY: the functions have the signatures the type encodings give (object return /
        // void, self, _cmd, one object). class_addMethod leaves a method the class already has.
        unsafe {
            let cls = cls as *const AnyClass as *mut AnyClass;
            let added = class_addMethod(cls, sel!(applicationDockMenu:), std::mem::transmute::<MenuFn, Imp>(dock_menu), c"@@:@".as_ptr()).as_bool()
                && class_addMethod(cls, sel!(nibOpenRecent:), std::mem::transmute::<OpenFn, Imp>(open_recent), c"v@:@".as_ptr()).as_bool();
            if !added {
                crate::control::log("warn", "dock: the application delegate has its own Dock menu; no recent folders there");
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn same_names_say_where() {
            let e = |p: Option<&str>, r: &str| Entry { profile: p.map(Into::into), root: r.into() };
            let list = [e(None, "/srv/tidepool"), e(Some("gpu"), "~/tidepool"), e(None, "/srv/reef")];
            assert_eq!(titles(&list), ["tidepool — /srv/tidepool", "tidepool — @gpu  ~/tidepool", "reef"]);
        }
    }
}

#[cfg(target_os = "macos")]
pub use mac::install;

#[cfg(not(target_os = "macos"))]
pub fn install() {}
