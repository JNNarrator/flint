//! Store (UWP) apps, by the name Windows shows for them.
//!
//! The file index can only find what is on disk, and a packaged app has no
//! launchable file: `C:\Program Files\WindowsApps\...` is ACL-locked and its
//! internal executable is not the thing a user opens. Windows lists these in
//! the `shell:AppsFolder` namespace instead, next to the desktop shortcuts,
//! and each one is opened by its *AppUserModelId*.
//!
//! So the enumeration is the shell's: `IShellFolder::EnumObjects` over
//! `shell:AppsFolder`, the display name for the row and the parsing name for
//! the id. Only entries whose parsing name is an AUMID (`Family!App`) are
//! kept - the rest are `.lnk` files the file index already has, and listing
//! them twice would put two identical rows in the result list.
//!
//! COM calls are slow and can fail on a machine where the shell is not ready;
//! every failure here becomes "no store apps", never a crash.

use std::ffi::c_void;

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoTaskMemFree,
};
use windows::Win32::UI::Shell::Common::{ITEMIDLIST, STRRET};
use windows::Win32::UI::Shell::{
    IEnumIDList, IShellFolder, SHBindToParent, SHCONTF_FOLDERS, SHCONTF_NONFOLDERS,
    SHGDN_FORPARSING, SHGDN_NORMAL, SHGDNF, SHParseDisplayName, StrRetToBufW,
};
use windows::core::HSTRING;

/// A packaged app as Windows lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreApp {
    /// The name the Start Menu shows, in the user's language.
    pub name: String,
    /// `PackageFamilyName!AppId` - what `shell:AppsFolder\<aumid>` opens.
    pub aumid: String,
}

/// Every packaged app the Start Menu lists. Empty when the shell cannot be
/// asked, which is not an error worth failing a startup over.
pub fn store_apps() -> Vec<StoreApp> {
    let mut apps = Vec::new();
    if let Err(error) = enumerate(&mut apps) {
        tracing::debug!(target: "flint", %error, "could not list store apps");
        return Vec::new();
    }
    apps.sort_by(|a, b| a.name.cmp(&b.name));
    apps.dedup_by(|a, b| a.aumid == b.aumid);
    apps
}

/// Whether a parsing name is an AppUserModelId rather than a file path.
///
/// A `.lnk` or a path is a desktop app the file index already carries; only a
/// packaged app's id has the `PackageFamilyName!AppId` shape.
fn looks_packaged(id: &str) -> bool {
    id.contains('!') && !id.contains('\\') && !id.ends_with(".lnk")
}

fn enumerate(apps: &mut Vec<StoreApp>) -> windows::core::Result<()> {
    // SAFETY: every pointer below comes from a call that returned success and
    // is released before this function returns. A thread that is already in
    // an apartment gets `S_FALSE`, which is not an error.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);

        let mut folder_pidl: *mut ITEMIDLIST = std::ptr::null_mut();
        SHParseDisplayName(
            &HSTRING::from("shell:AppsFolder"),
            None,
            &mut folder_pidl,
            0,
            None,
        )?;
        if folder_pidl.is_null() {
            return Ok(());
        }
        // From here the PIDL is ours; the guard frees it on every path out.
        let _folder_guard = Pidl::new(folder_pidl);

        // `SHBindToParent` answers the *parent* of the item plus the item's own
        // (single-level) PIDL; binding that to an `IShellFolder` is the folder
        // we want to enumerate.
        let mut child: *mut ITEMIDLIST = std::ptr::null_mut();
        let desktop: IShellFolder = SHBindToParent(folder_pidl, Some(&mut child))?;
        if child.is_null() {
            return Ok(());
        }
        let _child_guard = Pidl::new(child);
        let folder: IShellFolder = desktop.BindToObject(child, None)?;

        let mut list: Option<IEnumIDList> = None;
        let flags = SHCONTF_FOLDERS.0 | SHCONTF_NONFOLDERS.0;
        folder
            .EnumObjects(HWND::default(), flags as u32, &mut list)
            .ok()?;
        let Some(list) = list else {
            return Ok(());
        };

        loop {
            let mut items: [*mut ITEMIDLIST; 1] = [std::ptr::null_mut()];
            let mut fetched = 0u32;
            let _ = list.Next(&mut items, Some(&mut fetched));
            if fetched == 0 || items[0].is_null() {
                break;
            }
            let pidl = items[0];
            let _item_guard = Pidl::new(pidl);

            let Some(aumid) = display_name(&folder, pidl, SHGDN_FORPARSING) else {
                continue;
            };
            if !looks_packaged(&aumid) {
                continue;
            }
            let Some(name) = display_name(&folder, pidl, SHGDN_NORMAL) else {
                continue;
            };
            if name.is_empty() {
                continue;
            }
            apps.push(StoreApp { name, aumid });
        }
    }
    Ok(())
}

/// One of the folder's display names for an item.
unsafe fn display_name(
    folder: &IShellFolder,
    pidl: *mut ITEMIDLIST,
    flags: SHGDNF,
) -> Option<String> {
    let mut strret = STRRET::default();
    // SAFETY: `pidl` is a child of `folder` and lives for the call.
    unsafe {
        folder.GetDisplayNameOf(pidl, flags, &mut strret).ok()?;
        let mut buffer = [0u16; 260];
        StrRetToBufW(&mut strret, Some(pidl), &mut buffer).ok()?;
        let len = buffer.iter().position(|&unit| unit == 0).unwrap_or(0);
        (len > 0).then(|| String::from_utf16_lossy(&buffer[..len]))
    }
}

/// A PIDL owned by this module: `SHParseDisplayName` and `IEnumIDList::Next`
/// both hand out memory the caller must free with `CoTaskMemFree`.
struct Pidl(*mut c_void);

impl Pidl {
    fn new<T>(pointer: *mut T) -> Self {
        Self(pointer.cast())
    }
}

impl Drop for Pidl {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the pointer came from the shell and is freed once.
            unsafe { CoTaskMemFree(Some(self.0)) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shortcut_is_not_a_packaged_app() {
        // The filter that keeps `.lnk` paths out of the store-app list.
        assert!(!looks_packaged(
            r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs\Chrome.lnk"
        ));
        assert!(looks_packaged(
            "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"
        ));
        assert!(looks_packaged(
            "Microsoft.MicrosoftEdge_8wekyb3d8bbwe!MicrosoftEdge"
        ));
    }
}
