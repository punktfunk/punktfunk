//! A scheduled task read and driven through the Task Scheduler's own COM API. PowerShell's
//! `*-ScheduledTask` cmdlets go through a CIM provider, and a box where that provider fails would
//! report a running task as missing and refuse to start it.

use windows::core::{Result, BSTR};
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::TaskScheduler::{
    IRegisteredTask, ITaskFolder, ITaskService, TaskScheduler, TASK_LOGON_SERVICE_ACCOUNT,
    TASK_STATE_DISABLED, TASK_STATE_RUNNING, TASK_UPDATE,
};
use windows::Win32::System::Variant::VARIANT;

/// `NT AUTHORITY\LocalService`, the account the plugin runner's task runs as.
const LOCAL_SERVICE: &str = "S-1-5-19";

/// A task that exists.
pub(crate) struct TaskInfo {
    pub enabled: bool,
    pub running: bool,
    /// The account the task runs as, as Task Scheduler names it.
    pub principal: Option<String>,
}

/// The task `name` in the root folder: `Ok(None)` when there is none, `Err` when Task Scheduler
/// did not answer.
pub(crate) fn query(name: &str) -> Result<Option<TaskInfo>> {
    com(|| {
        let task = match task(&root()?, name) {
            Ok(task) => task,
            Err(e)
                if e.code() == ERROR_FILE_NOT_FOUND.to_hresult()
                    || e.code() == ERROR_PATH_NOT_FOUND.to_hresult() =>
            {
                return Ok(None)
            }
            Err(e) => return Err(e),
        };
        // SAFETY: COM calls on interfaces owned here; `user` outlives the call that writes it.
        unsafe {
            let state = task.State()?;
            let mut user = BSTR::new();
            let principal = task
                .Definition()
                .and_then(|d| d.Principal())
                .and_then(|p| p.UserId(&mut user))
                .ok()
                .map(|()| user.to_string())
                .filter(|u| !u.is_empty());
            Ok(Some(TaskInfo {
                enabled: state != TASK_STATE_DISABLED,
                running: state == TASK_STATE_RUNNING,
                principal,
            }))
        }
    })
}

/// Switch the task on or off. Off does not end a running instance: [`stop`] does.
pub(crate) fn set_enabled(name: &str, enabled: bool) -> Result<()> {
    // SAFETY: a COM call on an interface owned here.
    com(|| unsafe { task(&root()?, name)?.SetEnabled(enabled.into()) })
}

/// Start an instance now. A task already running keeps its one instance.
pub(crate) fn start(name: &str) -> Result<()> {
    // SAFETY: COM calls on interfaces owned here; the empty VARIANT passes no arguments.
    com(|| unsafe { task(&root()?, name)?.Run(&VARIANT::default()).map(drop) })
}

/// End every running instance.
pub(crate) fn stop(name: &str) -> Result<()> {
    // SAFETY: a COM call on an interface owned here.
    com(|| unsafe { task(&root()?, name)?.Stop(0) })
}

/// Make the task run as LocalService, keeping the rest of its definition. A service account
/// needs no stored password, so the empty VARIANTs leave the account to the definition.
pub(crate) fn run_as_local_service(name: &str) -> Result<()> {
    com(|| {
        let folder = root()?;
        // SAFETY: COM calls on interfaces owned here; every BSTR and VARIANT outlives its call.
        unsafe {
            let definition = task(&folder, name)?.Definition()?;
            let principal = definition.Principal()?;
            principal.SetUserId(&BSTR::from(LOCAL_SERVICE))?;
            principal.SetLogonType(TASK_LOGON_SERVICE_ACCOUNT)?;
            let none = VARIANT::default();
            folder
                .RegisterTaskDefinition(
                    &BSTR::from(name),
                    &definition,
                    TASK_UPDATE.0,
                    &none,
                    &none,
                    TASK_LOGON_SERVICE_ACCOUNT,
                    &none,
                )
                .map(drop)
        }
    })
}

/// `f` with COM up on this thread. `f` drops every interface it made before this returns.
fn com<R>(f: impl FnOnce() -> Result<R>) -> Result<R> {
    // SAFETY: a successful init (S_OK or S_FALSE) is balanced by the one `CoUninitialize` below.
    // On a thread already in the other apartment kind the init fails, COM still works, and
    // nothing is balanced.
    let up = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let out = f();
    if up {
        // SAFETY: balances the successful init above; `f` holds no interface any more.
        unsafe { CoUninitialize() };
    }
    out
}

/// The local Task Scheduler's root folder, as the calling account.
fn root() -> Result<ITaskFolder> {
    // SAFETY: COM calls on interfaces owned here; the empty VARIANTs ask for the local machine as
    // the calling account.
    unsafe {
        let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        let local = VARIANT::default();
        service.Connect(&local, &local, &local, &local)?;
        service.GetFolder(&BSTR::from("\\"))
    }
}

fn task(folder: &ITaskFolder, name: &str) -> Result<IRegisteredTask> {
    // SAFETY: a COM call on an interface the caller owns.
    unsafe { folder.GetTask(&BSTR::from(name)) }
}
