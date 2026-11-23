//! Windows process listing with `CreateToolhelp32Snapshot`.

use super::detect::{Process, ProcessSource, ProcessTable};
use std::io;
use std::path::{Path, PathBuf};
use winsafe::{HKEY, HPROCESS, HPROCESSLIST, RegistryValue, co};

/// The real process table.
#[derive(Debug, Default)]
pub struct SystemProcesses;

fn err(e: co::ERROR) -> io::Error {
    io::Error::from_raw_os_error(e.raw() as i32)
}

impl ProcessSource for SystemProcesses {
    fn list(&self) -> io::Result<ProcessTable> {
        let me = std::process::id();
        let mut list =
            HPROCESSLIST::CreateToolhelp32Snapshot(co::TH32CS::SNAPPROCESS, None).map_err(err)?;
        let (mut processes, mut saw_self) = (Vec::new(), false);
        for e in list.iter_processes() {
            let e = e.map_err(err)?;
            let pid = e.th32ProcessID;
            saw_self |= pid == me;
            // 0 and 4 are the idle and system pseudo-processes.
            if pid != me && pid != 0 && pid != 4 {
                processes.push(process(pid, e.szExeFile()));
            }
        }
        match saw_self {
            true => {
                Ok(ProcessTable { processes, steam_running: running_app_id(), detailed: false })
            }
            false => Err(io::Error::other("the process list is incomplete")),
        }
    }
}

fn process(pid: u32, name: String) -> Process {
    let exe = HPROCESS::OpenProcess(co::PROCESS::QUERY_LIMITED_INFORMATION, false, pid)
        .and_then(|h| h.QueryFullProcessImageName(co::PROCESS_NAME::WIN32))
        .ok()
        .map(PathBuf::from);
    // Services of other accounts cannot be opened; Windows' own are no games.
    let opaque = exe.is_none() && !is_system(&name);
    Process { pid, name, exe, opaque, ..Process::default() }
}

fn is_system(name: &str) -> bool {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    Path::new(&root).join("System32").join(name).is_file()
}

/// A cheap extra hint; anything unexpected simply means "no hint".
fn running_app_id() -> Option<u32> {
    let v = HKEY::CURRENT_USER.RegGetValue(
        Some(r"Software\Valve\Steam"),
        Some("RunningAppID"),
        co::RRF::RT_REG_DWORD,
    );
    match v {
        Ok(RegistryValue::Dword(id)) if id != 0 => Some(id),
        _ => None,
    }
}
