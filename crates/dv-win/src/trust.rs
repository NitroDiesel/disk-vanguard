//! Which part of a program's path somebody other than an administrator could change. A program that Windows starts as
//! SYSTEM must not be replaceable by ordinary users. Read-only: it looks at owners and access lists.

use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr;

use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Authorization::{ConvertSidToStringSidW, GetNamedSecurityInfoW, SE_FILE_OBJECT};
use windows_sys::Win32::Security::{GetAce, ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, INHERIT_ONLY_ACE, OWNER_SECURITY_INFORMATION, PSID};

const DELETE: u32 = 0x1_0000;
const WRITE_DAC: u32 = 0x4_0000;
const WRITE_OWNER: u32 = 0x8_0000;
const GENERIC_ALL: u32 = 0x1000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
/// FILE_WRITE_DATA for a file, FILE_ADD_FILE for a folder.
const WRITE_OR_ADD_FILE: u32 = 0x2;
const APPEND: u32 = 0x4;
const DELETE_CHILD: u32 = 0x40;
/// Rights that let somebody swap the object itself, or give themselves the right to.
const TAKE_OVER: u32 = DELETE | WRITE_DAC | WRITE_OWNER | GENERIC_ALL | GENERIC_WRITE;

/// What an object on the path is, which decides the rights that matter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Program,
    /// The program's own folder: a DLL added here is loaded by the program.
    Folder,
    /// A folder further up. Adding files here is harmless (every user may do so in `C:\`), renaming folders is not.
    Above,
}

impl Place {
    fn dangerous(self) -> u32 {
        TAKE_OVER
            | match self {
                Place::Program => WRITE_OR_ADD_FILE | APPEND,
                Place::Folder => WRITE_OR_ADD_FILE | DELETE_CHILD,
                Place::Above => DELETE_CHILD,
            }
    }
}

/// SYSTEM, Administrators, TrustedInstaller, the local Administrator account and Domain Admins. CREATOR OWNER and OWNER
/// RIGHTS stand for the owner, which is checked by itself.
fn trusted(sid: &str) -> bool {
    const SIDS: [&str; 5] = ["S-1-5-18", "S-1-5-32-544", "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464", "S-1-3-0", "S-1-3-4"];
    SIDS.contains(&sid) || (sid.starts_with("S-1-5-21-") && (sid.ends_with("-500") || sid.ends_with("-512")))
}

/// Whether anyone who is not trusted has a dangerous right. `aces` are the allowed ones, as (account, rights); `None` is
/// a missing access list, as on FAT, which gives everyone everything. Deny entries are not looked at, so in rare cases
/// this warns without need.
fn changeable(place: Place, owner: &str, aces: Option<&[(String, u32)]>) -> bool {
    !trusted(owner) || aces.is_none_or(|a| a.iter().any(|(sid, rights)| rights & place.dangerous() != 0 && !trusted(sid)))
}

fn sid_text(sid: PSID) -> io::Result<String> {
    let mut text = ptr::null_mut();
    // SAFETY: `sid` points into a security descriptor the caller keeps alive; `text` is a valid out-pointer.
    if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut n = 0;
    // SAFETY: on success `text` is a NUL-terminated string, read up to its end and then freed once, as documented.
    let s = unsafe {
        while *text.add(n) != 0 {
            n += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(text, n));
        LocalFree(text.cast());
        s
    };
    Ok(s)
}

/// The accounts and rights of the allow entries that apply to the object itself. `None` without an access list.
fn allowed(dacl: *const ACL) -> io::Result<Option<Vec<(String, u32)>>> {
    if dacl.is_null() {
        return Ok(None);
    }
    let mut out = Vec::new();
    // SAFETY: a non-null list from Windows is a valid ACL while its descriptor lives.
    let count = unsafe { (*dacl).AceCount };
    for i in 0..u32::from(count) {
        let mut ace = ptr::null_mut();
        // SAFETY: `dacl` as above; `ace` is a valid out-pointer.
        if unsafe { GetAce(dacl, i, &mut ace) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: every entry starts with an ACE_HEADER.
        let header = unsafe { *ace.cast::<ACE_HEADER>() };
        // ACCESS_ALLOWED_ACE_TYPE and ACCESS_ALLOWED_CALLBACK_ACE_TYPE share the layout read here.
        if !matches!(header.AceType, 0 | 9) || u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0 {
            continue;
        }
        let ace = ace.cast::<ACCESS_ALLOWED_ACE>();
        // SAFETY: the type was checked above; the account's SID starts at `SidStart` and lies inside the entry.
        let (rights, sid) = unsafe { ((*ace).Mask, ptr::addr_of_mut!((*ace).SidStart).cast()) };
        out.push((sid_text(sid)?, rights));
    }
    Ok(Some(out))
}

fn object_changeable(place: Place, path: &Path) -> io::Result<bool> {
    let name: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let (mut owner, mut dacl, mut sd) = (ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
    // SAFETY: `name` is NUL-terminated; the out-pointers are valid, and the unused ones may be null.
    let e = unsafe {
        GetNamedSecurityInfoW(name.as_ptr(), SE_FILE_OBJECT, OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION, &mut owner, ptr::null_mut(), &mut dacl, ptr::null_mut(), &mut sd)
    };
    if e != 0 {
        return Err(io::Error::from_raw_os_error(e as i32));
    }
    let r = sid_text(owner).and_then(|o| Ok(changeable(place, &o, allowed(dacl)?.as_deref())));
    // SAFETY: `sd` was allocated by GetNamedSecurityInfoW and is freed once; `owner` and `dacl` point into it.
    unsafe { LocalFree(sd) };
    r
}

/// The parts of `exe`'s path (the program, its folder, the folders above) that a user who is not an administrator could
/// change. Links are followed, and the paths on both sides checked.
pub fn changeable_by_users(exe: &Path) -> io::Result<Vec<PathBuf>> {
    let real = std::fs::canonicalize(exe)?;
    // `\\?\C:\…` reads better as `C:\…`.
    let real = match real.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(s) if !s.starts_with("UNC") => PathBuf::from(s),
        _ => real,
    };
    let mut out: Vec<PathBuf> = Vec::new();
    for start in [exe, &real] {
        for (i, path) in start.ancestors().enumerate() {
            let place = [Place::Program, Place::Folder].get(i).copied().unwrap_or(Place::Above);
            if !out.iter().any(|p| p == path) && object_changeable(place, path)? {
                out.push(path.to_path_buf());
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
    use windows_sys::Win32::Security::{GetSecurityDescriptorDacl, GetSecurityDescriptorOwner};

    /// [`changeable`] for a security descriptor written as text.
    fn check(place: Place, sddl: &str) -> bool {
        let text: Vec<u16> = sddl.encode_utf16().chain(Some(0)).collect();
        let (mut sd, mut owner, mut dacl) = (ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
        let (mut present, mut defaulted) = (0, 0);
        // SAFETY: `text` is NUL-terminated and every out-pointer is valid; the last two calls read the new descriptor.
        unsafe {
            assert_ne!(ConvertStringSecurityDescriptorToSecurityDescriptorW(text.as_ptr(), SDDL_REVISION_1, &mut sd, ptr::null_mut()), 0, "{sddl}");
            assert_ne!(GetSecurityDescriptorOwner(sd, &mut owner, &mut defaulted), 0);
            assert_ne!(GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted), 0);
        }
        let r = changeable(place, &sid_text(owner).unwrap(), allowed(dacl).unwrap().as_deref());
        // SAFETY: allocated above, freed once.
        unsafe { LocalFree(sd) };
        r
    }

    #[test]
    fn default_access_lists() {
        // Program Files, and a program in it: owned by TrustedInstaller or Administrators; users read and run.
        let ti = "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";
        let program_files = format!("O:{ti}D:PAI(A;;FA;;;{ti})(A;OICIIO;GA;;;SY)(A;;0x1301bf;;;SY)(A;;0x1301bf;;;BA)(A;OICIIO;GA;;;CO)(A;OICI;0x1200a9;;;BU)");
        assert!(!check(Place::Folder, &program_files) && !check(Place::Above, &program_files));
        assert!(!check(Place::Program, "O:BAD:AI(A;ID;FA;;;SY)(A;ID;FA;;;BA)(A;ID;0x1200a9;;;BU)"));

        // C:\ lets signed-in users make folders, and gives them "modify" only on what is created below it.
        let root = format!("O:{ti}D:PAI(A;OICI;FA;;;BA)(A;OICI;FA;;;SY)(A;OICI;0x1200a9;;;BU)(A;OICIIO;SDGXGWGR;;;AU)(A;;LC;;;AU)");
        assert!(!check(Place::Above, &root));
        // So a folder made there is theirs to change.
        let tools = "O:BAD:AI(A;OICIID;FA;;;BA)(A;OICIID;FA;;;SY)(A;OICIID;0x1200a9;;;BU)(A;ID;0x1301bf;;;AU)";
        assert!(check(Place::Program, tools) && check(Place::Folder, tools) && check(Place::Above, tools));
    }

    #[test]
    fn owners_missing_lists_and_single_rights() {
        assert!(check(Place::Program, "O:BUD:P(A;;FA;;;BA)"), "an owner can always change the list");
        assert!(check(Place::Program, "O:BA"), "no list, as on FAT");
        // Adding a file: a DLL next to the program is loaded, further up it does nothing.
        let add = "O:BAD:P(A;;FA;;;BA)(A;;0x2;;;BU)";
        assert_eq!([Place::Program, Place::Folder, Place::Above].map(|p| check(p, add)), [true, true, false]);
        for right in ["0x40", "SD", "WD", "WO", "GA", "GW"] {
            assert!(check(Place::Above, &format!("O:BAD:P(A;;{right};;;BU)")), "{right}");
        }
    }

    #[test]
    fn a_program_ordinary_users_can_change_is_found() {
        let dir = std::env::temp_dir().join(format!("dv-trust-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("dvg.exe");
        std::fs::write(&exe, b"").unwrap();
        // The temp folder of the built-in Administrator, as on a CI machine, is safe by itself. So let Users change this one.
        let icacls = Path::new(&std::env::var_os("SystemRoot").unwrap()).join("System32/icacls.exe");
        let granted = std::process::Command::new(icacls).arg(&dir).args(["/grant", "*S-1-5-32-545:(OI)(CI)M"]).output().unwrap();
        let found = changeable_by_users(&exe);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(granted.status.success(), "{granted:?}");
        let found = found.unwrap();
        assert!(found.contains(&exe) && found.contains(&dir), "{found:?}");
        assert!(changeable_by_users(&exe).is_err(), "a program that does not exist");
    }
}
