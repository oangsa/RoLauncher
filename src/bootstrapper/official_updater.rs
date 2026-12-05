//! Windows lifecycle for a stock updater and its child processes.

use super::error::{BootstrapperError, ErrorKind};
use crate::roblox_install::ProtocolHandlerKind;
use std::ffi::OsStr;
use std::io;
use std::mem::{size_of, size_of_val};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::ptr::{null, null_mut};
use std::time::Duration;
use windows_sys::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, GetLastError, HANDLE,
};
use windows_sys::Win32::System::JobObjects::{
    CreateJobObjectW, IsProcessInJob, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
    JobObjectBasicAccountingInformation, OpenJobObjectW, QueryInformationJobObject,
};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, DETACHED_PROCESS, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT,
    GetCurrentProcess, GetExitCodeProcess, InitializeProcThreadAttributeList,
    LPPROC_THREAD_ATTRIBUTE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST, PROCESS_INFORMATION,
    STARTUPINFOEXW, UpdateProcThreadAttribute,
};

pub(crate) const JOB_NAME: &str = r"Local\RoLauncher.OfficialRobloxUpdater";
const POLL_INTERVAL: Duration = Duration::from_millis(250);
const WORKER_UNAVAILABLE: i32 = 1;
const WORKER_INTEGRITY_FAILURE: i32 = 2;

pub(crate) fn supports_handler(handler: ProtocolHandlerKind) -> bool {
    matches!(
        handler,
        ProtocolHandlerKind::OfficialPlayer | ProtocolHandlerKind::RoLauncher
    )
}

pub(crate) struct OfficialUpdater {
    job: OwnedHandle,
    process: OwnedHandle,
}

/// Rejects work while another invocation owns the stock updater job.
pub(crate) fn ensure_idle(name: &str) -> Result<(), BootstrapperError> {
    match open_job(name).map_err(|error| {
        BootstrapperError::new(
            ErrorKind::Contention,
            format!("Could not confirm the Official Roblox updater is idle: {error}"),
        )
    })? {
        Some(_) => Err(update_in_progress()),
        None => Ok(()),
    }
}

fn open_job(name: &str) -> io::Result<Option<OwnedHandle>> {
    const JOB_OBJECT_QUERY: u32 = 4;
    let name = wide(name)?;
    // SAFETY: The job name is NUL-terminated, and the returned handle is owned.
    let handle = unsafe { OpenJobObjectW(JOB_OBJECT_QUERY, 0, name.as_ptr()) };
    if !handle.is_null() {
        // SAFETY: OpenJobObjectW returned a valid owned handle.
        return Ok(Some(unsafe { OwnedHandle::from_raw_handle(handle) }));
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) {
        Ok(None)
    } else {
        Err(error)
    }
}

pub(crate) fn reserve_job(name: &str) -> Result<OwnedHandle, BootstrapperError> {
    let name = wide(name).map_err(updater_io)?;
    // SAFETY: The job name is NUL-terminated and the default security descriptor applies.
    let (job, already_exists) = unsafe {
        let handle = CreateJobObjectW(null(), name.as_ptr());
        if handle.is_null() {
            return Err(updater_io(io::Error::last_os_error()));
        }
        let already_exists = GetLastError() == ERROR_ALREADY_EXISTS;
        (OwnedHandle::from_raw_handle(handle), already_exists)
    };
    if already_exists {
        return Err(update_in_progress());
    }
    Ok(job)
}

impl OfficialUpdater {
    pub(crate) fn start(installer: &Path) -> Result<Self, BootstrapperError> {
        let worker = std::env::current_exe().map_err(updater_io)?;
        let directory = worker.parent().ok_or_else(|| {
            BootstrapperError::new(
                ErrorKind::Unavailable,
                "Could not resolve the updater worker directory.",
            )
        })?;
        let mut arguments = std::ffi::OsString::from("--official-updater-worker \"");
        arguments.push(installer.as_os_str());
        arguments.push("\"");
        Self::start_worker(JOB_NAME, &worker, directory, &arguments)
    }

    fn start_worker(
        name: &str,
        worker: &Path,
        directory: &Path,
        arguments: &OsStr,
    ) -> Result<Self, BootstrapperError> {
        let application = wide(worker).map_err(updater_io)?;
        let directory = wide(directory).map_err(updater_io)?;
        let mut command = Vec::from([u16::from(b'"')]);
        command.extend_from_slice(&application[..application.len() - 1]);
        command.extend_from_slice(&[u16::from(b'"'), u16::from(b' ')]);
        command.extend_from_slice(&wide(arguments).map_err(updater_io)?);

        let job = reserve_job(name)?;

        // The kernel assigns the job before the worker can run and spawn the installer.
        let jobs = [job.as_raw_handle()];
        let mut size = 0;
        // SAFETY: Passing a null list requests the required size in bytes.
        unsafe { InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut size) };
        let mut buffer = vec![0usize; size.div_ceil(size_of::<usize>())];
        let list = buffer.as_mut_ptr().cast();
        // SAFETY: The aligned buffer has at least the requested size and lives through creation.
        if unsafe { InitializeProcThreadAttributeList(list, 1, 0, &mut size) } == 0 {
            return Err(updater_io(io::Error::last_os_error()));
        }
        let list = AttributeList(list);
        // SAFETY: The initialized list and the valid job handle array both outlive CreateProcessW.
        if unsafe {
            UpdateProcThreadAttribute(
                list.0,
                0,
                PROC_THREAD_ATTRIBUTE_JOB_LIST as usize,
                jobs.as_ptr().cast(),
                size_of_val(&jobs),
                null_mut(),
                null(),
            )
        } == 0
        {
            return Err(updater_io(io::Error::last_os_error()));
        }
        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.lpAttributeList = list.0;
        let mut process = PROCESS_INFORMATION::default();
        // SAFETY: Strings are terminated, command is writable, and the Win32 structs are valid.
        if unsafe {
            CreateProcessW(
                application.as_ptr(),
                command.as_mut_ptr(),
                null(),
                null(),
                0,
                EXTENDED_STARTUPINFO_PRESENT | DETACHED_PROCESS,
                null(),
                directory.as_ptr(),
                &startup.StartupInfo,
                &mut process,
            )
        } == 0
        {
            return Err(updater_io(io::Error::last_os_error()));
        }
        // SAFETY: Successful creation returned one owned thread and process handle.
        let process = unsafe {
            drop(OwnedHandle::from_raw_handle(process.hThread));
            OwnedHandle::from_raw_handle(process.hProcess)
        };
        Ok(Self { job, process })
    }

    pub(crate) async fn wait(&self, timeout: Duration) -> Result<(), BootstrapperError> {
        tokio::time::timeout(timeout, async {
            loop {
                if active_processes(self.job.as_raw_handle()).map_err(updater_io)? == 0 {
                    let mut code = 0;
                    // SAFETY: The process handle is owned and code is valid writable storage.
                    if unsafe { GetExitCodeProcess(self.process.as_raw_handle(), &mut code) } == 0 {
                        return Err(updater_io(io::Error::last_os_error()));
                    }
                    return match code as i32 {
                        0 => Ok(()),
                        WORKER_INTEGRITY_FAILURE => Err(BootstrapperError::new(
                            ErrorKind::Integrity,
                            "The Official Roblox updater could not verify the selected installer.",
                        )),
                        _ => Err(BootstrapperError::new(
                            ErrorKind::Unavailable,
                            "The Official Roblox updater did not complete successfully.",
                        )),
                    };
                }
                tokio::time::sleep(POLL_INTERVAL).await;
            }
        })
        .await
        .map_err(|_| {
            BootstrapperError::new(
                ErrorKind::Timeout,
                "The Official Roblox updater is still running. Wait for it to finish, then retry.",
            )
        })?
    }
}

// The worker must own a handle before starting the installer. If the Supervisor dies
// before handoff, opening the job fails and the worker exits without modifying Roblox.
fn worker_job(name: &str) -> Option<OwnedHandle> {
    let job = open_job(name).ok()??;
    let mut member = 0;
    // SAFETY: The job is owned, the current process pseudo-handle is valid, and member is writable.
    let ok = unsafe { IsProcessInJob(GetCurrentProcess(), job.as_raw_handle(), &mut member) };
    (ok != 0 && member != 0).then_some(job)
}

fn finish_worker(job: &OwnedHandle, mut child: std::process::Child) -> bool {
    let result = child.wait().is_ok_and(|status| status.success());
    drop(child);
    // The updater can hand off to a child before exiting. Keep the name reachable until
    // every descendant has exited, even after a cancelled request or Supervisor restart.
    while !matches!(active_processes(job.as_raw_handle()), Ok(1)) {
        std::thread::sleep(POLL_INTERVAL);
    }
    result
}

/// Returns the exit code for the updater worker's stock installation attempt.
pub fn run_official_updater_worker(installer: &Path) -> i32 {
    use super::deployment::official_install_paths;
    use super::integrity::verify_authenticode_publisher;
    use crate::roblox_install::{discover_default_installations, is_reparse_or_symlink};

    let Some(job) = worker_job(JOB_NAME) else {
        return WORKER_UNAVAILABLE;
    };
    let installation = discover_default_installations();
    let Some(directory) = installation.active_version_dir.as_deref() else {
        return WORKER_INTEGRITY_FAILURE;
    };
    if !supports_handler(installation.protocol_handler_kind) {
        return WORKER_UNAVAILABLE;
    }
    if installation.target_mismatch
        || directory.parent() != official_install_paths().0.as_deref()
        || installer != directory.join("RobloxPlayerInstaller.exe")
        || is_reparse_or_symlink(installer)
        || is_reparse_or_symlink(directory)
        || verify_authenticode_publisher(installer, "Roblox Corporation").is_err()
    {
        return WORKER_INTEGRITY_FAILURE;
    }
    // A hidden console can add a console host that lives as long as the worker.
    let success = Command::new(installer)
        .args(["-install", "-silent"])
        .current_dir(directory)
        .creation_flags(DETACHED_PROCESS)
        .spawn()
        .is_ok_and(|child| finish_worker(&job, child));
    if success { 0 } else { WORKER_UNAVAILABLE }
}

struct AttributeList(LPPROC_THREAD_ATTRIBUTE_LIST);

impl Drop for AttributeList {
    fn drop(&mut self) {
        // SAFETY: Only a successfully initialized list is wrapped, and its buffer is still live.
        unsafe { DeleteProcThreadAttributeList(self.0) };
    }
}

fn active_processes(job: HANDLE) -> io::Result<u32> {
    let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
    // SAFETY: The handle is valid and info has the size and layout for the requested class.
    if unsafe {
        QueryInformationJobObject(
            job,
            JobObjectBasicAccountingInformation,
            (&mut info as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
            size_of_val(&info) as u32,
            null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(info.ActiveProcesses)
}

fn wide(value: impl AsRef<OsStr>) -> io::Result<Vec<u16>> {
    let mut value: Vec<_> = value.as_ref().encode_wide().collect();
    if value.contains(&0) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "embedded NUL"));
    }
    value.push(0);
    Ok(value)
}

fn update_in_progress() -> BootstrapperError {
    BootstrapperError::new(
        ErrorKind::Contention,
        "The Official Roblox updater is still running. Wait for it to finish, then retry.",
    )
}

fn updater_io(error: io::Error) -> BootstrapperError {
    BootstrapperError::new(
        ErrorKind::Unavailable,
        format!("Official Roblox updater: {error}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    const FIXTURE_TEST_ARGS: [&str; 2] = [
        "--exact",
        "bootstrapper::official_updater::tests::official_updater_fixture_worker",
    ];
    const FIXTURE_CHILD: &str = "ROLAUNCHER_UPDATER_FIXTURE_CHILD";

    #[test]
    fn official_updater_fixture_worker() {
        let directory = std::env::current_dir().unwrap();
        let Some(name) = directory.file_name().and_then(OsStr::to_str) else {
            return;
        };
        if !name.starts_with("RoLauncher.UpdaterTest.") {
            return;
        }
        if std::env::var_os(FIXTURE_CHILD).is_some() {
            let deadline = Instant::now() + Duration::from_secs(30);
            while !Path::new("release").is_file() {
                assert!(
                    Instant::now() < deadline,
                    "updater fixture release timed out"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
            return;
        }
        let job = worker_job(&format!(r"Local\{name}")).unwrap();
        let child = Command::new(std::env::current_exe().unwrap())
            .args(FIXTURE_TEST_ARGS)
            .env(FIXTURE_CHILD, "1")
            .creation_flags(DETACHED_PROCESS)
            .spawn()
            .unwrap();
        std::fs::write("ready", []).unwrap();
        assert!(finish_worker(&job, child));
    }

    #[tokio::test]
    async fn timeout_and_cancellation_keep_retry_and_launch_blocked_until_updater_exits() {
        let name = format!("RoLauncher.UpdaterTest.{}", uuid::Uuid::new_v4());
        let directory = std::env::temp_dir().join(&name);
        let name = format!(r"Local\{name}");
        std::fs::create_dir(&directory).unwrap();
        let worker = std::env::current_exe().unwrap();
        let arguments = FIXTURE_TEST_ARGS.join(" ");
        let start =
            || OfficialUpdater::start_worker(&name, &worker, &directory, OsStr::new(&arguments));

        let updater = start().unwrap();
        tokio::time::timeout(Duration::from_secs(20), async {
            while !directory.join("ready").is_file() {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("updater fixture did not acquire its job");
        assert_eq!(
            updater.wait(Duration::ZERO).await.unwrap_err().kind,
            ErrorKind::Timeout
        );
        assert_eq!(start().err().unwrap().kind, ErrorKind::Contention);
        assert_eq!(ensure_idle(&name).unwrap_err().kind, ErrorKind::Contention);

        {
            let mut wait = std::pin::pin!(updater.wait(Duration::from_secs(10)));
            assert!(
                std::future::poll_fn(|context| {
                    std::task::Poll::Ready(wait.as_mut().poll(context).is_pending())
                })
                .await
            );
        }
        // A cancelled wait and a restarted Supervisor both leave the worker in charge.
        drop(updater);
        assert_eq!(ensure_idle(&name).unwrap_err().kind, ErrorKind::Contention);
        assert_eq!(start().err().unwrap().kind, ErrorKind::Contention);

        std::fs::write(directory.join("release"), []).unwrap();
        tokio::time::timeout(Duration::from_secs(20), async {
            while ensure_idle(&name).is_err() {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("updater fixture did not release its job");
        let retry = start().unwrap();
        retry.wait(Duration::from_secs(10)).await.unwrap();
        drop(retry);
        ensure_idle(&name).unwrap();
        std::fs::remove_dir_all(directory).unwrap();
    }
}
