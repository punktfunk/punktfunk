//! A scheduled task's state, read through the Task Scheduler's own COM API. PowerShell's
//! `Get-ScheduledTask` goes through a CIM provider, and a box where that provider fails would
//! report a running task as missing.

use windows::core::{Result, BSTR};
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::TaskScheduler::{
    ITaskService, TaskScheduler, TASK_STATE_DISABLED, TASK_STATE_RUNNING,
};
use windows::Win32::System::Variant::VARIANT;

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
    // SAFETY: a successful `CoInitializeEx` (S_OK or S_FALSE) is balanced by the one
    // `CoUninitialize` below, after `read` has dropped every interface it made. On a thread
    // already in an apartment of the other kind the init fails, COM still works, and nothing
    // is balanced.
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let out = read(name);
    if com {
        // SAFETY: balances the successful init above; `read` holds no interface any more.
        unsafe { CoUninitialize() };
    }
    out
}

fn read(name: &str) -> Result<Option<TaskInfo>> {
    // SAFETY: plain COM calls on interfaces this function owns; the empty VARIANTs ask for the
    // local machine as the current account, and `user` outlives the call that writes it.
    unsafe {
        let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        let local = VARIANT::default();
        service.Connect(&local, &local, &local, &local)?;
        let folder = service.GetFolder(&BSTR::from("\\"))?;
        let task = match folder.GetTask(&BSTR::from(name)) {
            Ok(task) => task,
            Err(e)
                if e.code() == ERROR_FILE_NOT_FOUND.to_hresult()
                    || e.code() == ERROR_PATH_NOT_FOUND.to_hresult() =>
            {
                return Ok(None)
            }
            Err(e) => return Err(e),
        };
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
}
