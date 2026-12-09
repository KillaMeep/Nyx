//! "Run as administrator without asking", the way Windows allows it for programs that are not
//! part of Windows: a scheduled task, set up once behind one permission prompt, that starts Nyx
//! with the highest rights the user has. Starting the task needs no prompt; Nyx starts it at
//! launch when it is not already elevated, and the elevated copy takes over.
//! Not offered on Linux.

/// the task's path in Task Scheduler
#[cfg(windows)]
const TASK: &str = r"\Nyx\Run as administrator";

/// Arguments handed from the copy that started the task to the elevated one, through this file.
fn handoff() -> std::path::PathBuf {
    std::env::temp_dir().join("nyx-elevated-args.txt")
}

/// Task Scheduler's API, for creating, removing and starting the task.
#[cfg(windows)]
mod scheduler {
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize};
    use windows::Win32::System::TaskScheduler::{ITaskFolder, ITaskService, TASK_CREATE_OR_UPDATE, TASK_LOGON_INTERACTIVE_TOKEN, TaskScheduler};
    use windows::Win32::System::Variant::VARIANT;
    use windows::core::BSTR;

    /// runs `f` with the root folder of a connected Task Scheduler
    fn with_root<T>(f: impl FnOnce(&ITaskFolder) -> windows::core::Result<T>) -> Result<T, String> {
        unsafe {
            let init = CoInitializeEx(None, COINIT_MULTITHREADED);
            let r = (|| {
                let svc: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
                let none = VARIANT::default();
                svc.Connect(&none, &none, &none, &none)?;
                f(&svc.GetFolder(&BSTR::from(r"\"))?)
            })();
            if init.is_ok() {
                CoUninitialize();
            }
            r.map_err(|e| e.message())
        }
    }

    /// creates the task from its XML, or replaces it
    pub fn register(task: &str, xml: &str) -> Result<(), String> {
        with_root(|root| unsafe {
            let none = VARIANT::default();
            root.RegisterTask(&BSTR::from(task), &BSTR::from(xml), TASK_CREATE_OR_UPDATE.0, &none, &none, TASK_LOGON_INTERACTIVE_TOKEN, &none).map(|_| ())
        })
    }

    pub fn delete(task: &str) -> Result<(), String> {
        with_root(|root| unsafe { root.DeleteTask(&BSTR::from(task), 0) })
    }

    /// a disabled task that is never run, created and removed with the current user's rights
    #[cfg(test)]
    #[test]
    fn registers_and_deletes_a_task() {
        let xml = r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Principals><Principal id="Author"><LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal></Principals>
  <Settings><Enabled>false</Enabled></Settings>
  <Actions Context="Author"><Exec><Command>C:\Windows\System32\rundll32.exe</Command></Exec></Actions>
</Task>"#;
        let name = r"\Nyx test task";
        register(name, xml).unwrap();
        assert!(super::listed(name));
        delete(name).unwrap();
        assert!(!super::listed(name));
    }

    pub fn run(task: &str) -> Result<(), String> {
        with_root(|root| unsafe { root.GetTask(&BSTR::from(task))?.Run(&VARIANT::default()).map(|_| ()) })
    }
}

/// whether the task exists; looked up in Task Scheduler's registry index, so checking at every
/// launch costs nothing
pub fn task_exists() -> bool {
    #[cfg(windows)]
    {
        listed(TASK)
    }
    #[cfg(not(windows))]
    false
}

/// whether Task Scheduler's index has a task at `task` ("\Folder\Name"). Without administrator
/// rights the key cannot be read, but opening it says "access denied" rather than "not found".
#[cfg(windows)]
fn listed(task: &str) -> bool {
    use windows_sys::Win32::System::Registry::{HKEY, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, RegCloseKey, RegOpenKeyExW};
    let path: Vec<u16> = format!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Schedule\TaskCache\Tree{task}").encode_utf16().chain(Some(0)).collect();
    let mut k: HKEY = std::ptr::null_mut();
    match unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, path.as_ptr(), 0, KEY_QUERY_VALUE, &mut k) } {
        0 => {
            unsafe { RegCloseKey(k) };
            true
        }
        // ERROR_ACCESS_DENIED
        5 => true,
        _ => false,
    }
}

/// The task's definition: no time limit (the default stops a task after three days), allowed on
/// battery, and normal priority (the default runs it below normal).
#[cfg(windows)]
fn task_xml(exe: &str) -> String {
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>Starts Nyx with administrator rights without asking. Made by Nyx; turn it off in Nyx's settings.</Description>
  </RegistrationInfo>
  <Principals>
    <Principal id="Author">
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>Parallel</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>false</StartWhenAvailable>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>4</Priority>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{}</Command>
      <Arguments>--from-task</Arguments>
    </Exec>
  </Actions>
</Task>
"#,
        esc(exe)
    )
}

/// The elevated helper's side: `nyx --admin-task on|off`. Returns the exit code.
pub fn helper_main(args: &[String]) -> i32 {
    #[cfg(windows)]
    {
        let on = args.iter().any(|a| a == "on");
        let r = if on {
            // the driver for CPU temperature and fans comes with it, under the same permission
            let _ = crate::sensors::install_pawnio();
            let Ok(exe) = std::env::current_exe() else { return 2 };
            scheduler::register(TASK, &task_xml(&exe.to_string_lossy()))
        } else {
            scheduler::delete(TASK)
        };
        if r.is_ok() { 0 } else { 1 }
    }
    #[cfg(not(windows))]
    {
        let _ = args;
        1
    }
}

/// Sets up the task (or removes it), asking for permission when Nyx is not elevated.
/// Ok(false) when the person said no at the prompt.
pub fn set_task(on: bool) -> Result<bool, String> {
    #[cfg(windows)]
    {
        let arg = if on { "on" } else { "off" };
        if crate::clean::is_elevated() {
            if helper_main(&[arg.to_string()]) != 0 {
                return Err("Windows did not accept the scheduled task.".into());
            }
        } else if !crate::clean::run_elevated_hidden(&["--admin-task", arg])? {
            return Ok(false);
        }
        if task_exists() != on {
            return Err(if on { "Windows did not create the scheduled task." } else { "Windows did not remove the scheduled task." }.into());
        }
        Ok(true)
    }
    #[cfg(not(windows))]
    {
        let _ = on;
        Err("Not available on Linux.".into())
    }
}

/// Starts the elevated copy through the task, handing it `args`. True when it was started; then
/// this copy should close.
pub fn launch_through_task(args: &[String]) -> bool {
    #[cfg(windows)]
    {
        // the first line says which copy of Nyx asked, so a task set up by another copy still starts this one
        let exe = std::env::current_exe().map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
        let text = std::iter::once(format!("exe={exe}")).chain(args.iter().cloned()).collect::<Vec<_>>().join("\n");
        if std::fs::write(handoff(), text).is_err() {
            return false;
        }
        let ok = scheduler::run(TASK).is_ok();
        if !ok {
            let _ = std::fs::remove_file(handoff());
        }
        ok
    }
    #[cfg(not(windows))]
    {
        let _ = args;
        false
    }
}

/// In the copy the task started: the copy of Nyx that asked (its path) and the arguments it was
/// given, when the request is recent.
pub fn take_handoff() -> (Option<String>, Vec<String>) {
    let p = handoff();
    let fresh = std::fs::metadata(&p).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|d| d.as_secs() < 30);
    let text = if fresh { std::fs::read_to_string(&p).unwrap_or_default() } else { String::new() };
    let _ = std::fs::remove_file(&p);
    let mut exe = None;
    let mut args = Vec::new();
    for l in text.lines().filter(|l| !l.is_empty()) {
        match l.strip_prefix("exe=") {
            Some(e) if exe.is_none() && args.is_empty() => exe = Some(e.to_string()),
            _ => args.push(l.to_string()),
        }
    }
    (exe, args)
}

#[cfg(all(test, windows))]
mod tests {
    #[test]
    fn finds_a_built_in_task() {
        assert!(super::listed(r"\Microsoft\Windows\Defrag\ScheduledDefrag"));
        assert!(!super::listed(r"\Microsoft\Windows\No Such Task Here"));
    }
}
