//! Windows: the taskbar button's right-click menu (its jump list) lists the recent folders
//! (recent.rs) under "Recent folders"; picking one starts nib.exe on it, a new window. The list
//! is written whenever a window records a folder, and Windows keeps it while nibble isn't running.
//!
//! WSL has none: its windows' taskbar buttons are WSLg's (msrdc), not nib's, so Open Recent
//! Folder (the palette) is the way there.

use crate::recent::Entry;

#[cfg(windows)]
mod win {
    use super::Entry;
    use windows::core::{Interface, HSTRING, PROPVARIANT};
    use windows::Win32::Storage::EnhancedStorage::PKEY_Title;
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::Shell::Common::{IObjectArray, IObjectCollection};
    use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
    use windows::Win32::UI::Shell::{DestinationList, EnumerableObjectCollection, ICustomDestinationList, IShellLinkW, ShellLink};

    /// A command line argument, quoted the way Windows splits them back.
    fn quote(a: &str) -> String {
        if !a.is_empty() && !a.contains([' ', '\t', '"']) {
            return a.to_owned();
        }
        let mut s = String::from('"');
        let mut slashes = 0;
        for c in a.chars() {
            match c {
                '\\' => slashes += 1,
                '"' => {
                    s.push_str(&"\\".repeat(slashes * 2 + 1));
                    s.push('"');
                    slashes = 0;
                }
                c => {
                    s.push_str(&"\\".repeat(slashes));
                    s.push(c);
                    slashes = 0;
                }
            }
        }
        s.push_str(&"\\".repeat(slashes * 2));
        s.push('"');
        s
    }

    fn link(exe: &HSTRING, e: &Entry) -> windows::core::Result<IShellLinkW> {
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.SetPath(exe)?;
            let args: Vec<String> = e.args().iter().map(|a| quote(a)).collect();
            link.SetArguments(&HSTRING::from(args.join(" ")))?;
            link.SetDescription(&HSTRING::from(e.place()))?;
            link.SetIconLocation(exe, 0)?;
            // The item's text in the jump list is the link's title.
            let props: IPropertyStore = link.cast()?;
            props.SetValue(&PKEY_Title, &PROPVARIANT::from(e.name().as_str()))?;
            props.Commit()?;
            Ok(link)
        }
    }

    pub fn write(list: &[Entry]) -> windows::core::Result<()> {
        let exe = HSTRING::from(std::env::current_exe().map_err(|e| windows::core::Error::new(windows::core::HRESULT(-1), e.to_string()))?.as_os_str());
        unsafe {
            // This thread may have COM already (S_FALSE / RPC_E_CHANGED_MODE): either is fine.
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let dl: ICustomDestinationList = CoCreateInstance(&DestinationList, None, CLSCTX_INPROC_SERVER)?;
            let mut slots = 0u32;
            // Items the person removed from the list; adding one of those again fails the category.
            let removed: IObjectArray = dl.BeginList(&mut slots)?;
            let removed_args: Vec<String> = (0..removed.GetCount()?)
                .filter_map(|i| removed.GetAt::<IShellLinkW>(i).ok())
                .filter_map(|l| {
                    let mut buf = [0u16; 2048];
                    l.GetArguments(&mut buf).ok()?;
                    let n = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
                    Some(String::from_utf16_lossy(&buf[..n]))
                })
                .collect();
            let items: IObjectCollection = CoCreateInstance(&EnumerableObjectCollection, None, CLSCTX_INPROC_SERVER)?;
            for e in list.iter().take(slots.max(1) as usize) {
                let args: Vec<String> = e.args().iter().map(|a| quote(a)).collect();
                if removed_args.contains(&args.join(" ")) {
                    continue;
                }
                items.AddObject(&link(&exe, e)?)?;
            }
            let arr: IObjectArray = items.cast()?;
            if arr.GetCount()? > 0 {
                dl.AppendCategory(&HSTRING::from("Recent folders"), &arr)?;
            }
            dl.CommitList()
        }
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn quotes_like_windows_splits() {
            assert_eq!(super::quote(r"C:\src\tidepool"), r"C:\src\tidepool");
            assert_eq!(super::quote(r"C:\my src\"), r#""C:\my src\\""#);
            assert_eq!(super::quote(r#"a"b"#), r#""a\"b""#);
        }
    }
}

/// Rewrite the jump list from `list` (Windows; nothing elsewhere). On a thread of its own: COM
/// and the shell can take a moment, and the window shouldn't wait for them.
#[cfg(windows)]
pub fn update(list: &[Entry]) {
    let list = list.to_vec();
    std::thread::spawn(move || {
        if let Err(e) = win::write(&list) {
            crate::control::log("warn", &format!("jump list: {e}"));
        }
    });
}

#[cfg(not(windows))]
pub fn update(_: &[Entry]) {}
