//! Windows: a job object holds one program together with everything it starts, so that ending it reaches exactly those processes.
//!
//! Windows records the membership when a process starts. Nothing is worked out later from parent process ids: an id is used again once its
//! process is gone, so a parent id does not say who started what.

use std::io;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::process::{Child, Command};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{
    CREATE_SUSPENDED, GetProcessIdOfThread, OpenThread, ResumeThread,
    THREAD_QUERY_LIMITED_INFORMATION, THREAD_SUSPEND_RESUME,
};

/// An unnamed job of this process. Its handle is not inherited.
pub struct Job(HANDLE);

impl Job {
    /// Starts `command` so that none of it runs outside a new job. `flags` are the further creation flags. With `kill_on_close` the job's
    /// processes also end when the job is dropped, or when this program ends however it ends.
    ///
    /// A program that can not be put into its job is ended again and not run.
    pub fn spawn(
        command: &mut Command,
        flags: u32,
        kill_on_close: bool,
    ) -> io::Result<(Child, Job)> {
        let job = Job::new(kill_on_close)?;
        command.creation_flags(flags | CREATE_SUSPENDED);
        let mut child = command.spawn()?;
        if let Err(e) = job.assign(&child).and_then(|()| resume(&child)) {
            job.end();
            // the child by its handle: it may not be in the job
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
        Ok((child, job))
    }

    fn new(kill_on_close: bool) -> io::Result<Job> {
        // SAFETY: no security attributes and no name; the returned handle is checked and then owned by `Job`.
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = Job(handle);
        if kill_on_close {
            // SAFETY: the structure is plain data for which all zeroes is valid, and its true size is announced.
            let set = unsafe {
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                SetInformationJobObject(
                    job.0,
                    JobObjectExtendedLimitInformation,
                    std::ptr::from_ref(&info).cast(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if set == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(job)
    }

    fn assign(&self, child: &Child) -> io::Result<()> {
        // SAFETY: both handles are open for the length of the call.
        if unsafe { AssignProcessToJobObject(self.0, child.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Ends every process in the job, and no other.
    pub fn end(&self) {
        // SAFETY: the handle is open.
        unsafe {
            TerminateJobObject(self.0, 1);
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: the handle is owned by this value and closed once.
        unsafe {
            CloseHandle(self.0);
        }
    }
}

/// Lets a program that was started suspended run. The standard library does not hand out its first thread, so it is found by the process id,
/// which belongs to this child for as long as `child` holds its handle.
fn resume(child: &Child) -> io::Result<()> {
    // SAFETY: the snapshot and every thread handle are checked and closed here; the entry has its size set as the calls require.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let mut entry: THREADENTRY32 = std::mem::zeroed();
        entry.dwSize = size_of::<THREADENTRY32>() as u32;
        let mut resumed = false;
        let mut more = Thread32First(snapshot, &mut entry);
        while more != 0 {
            if entry.th32OwnerProcessID == child.id() {
                let thread = OpenThread(
                    THREAD_SUSPEND_RESUME | THREAD_QUERY_LIMITED_INFORMATION,
                    0,
                    entry.th32ThreadID,
                );
                if !thread.is_null() {
                    // asked of the open handle: the id of a thread is used again like that of a process
                    if GetProcessIdOfThread(thread) == child.id()
                        && ResumeThread(thread) != u32::MAX
                    {
                        resumed = true;
                    }
                    CloseHandle(thread);
                }
            }
            more = Thread32Next(snapshot, &mut entry);
        }
        CloseHandle(snapshot);
        if resumed {
            Ok(())
        } else {
            Err(io::Error::other("the program could not be started"))
        }
    }
}

#[cfg(test)]
mod tests {
    //! Every process here is started by the test, and is ended only through its job or through a handle the test holds.

    use super::*;
    use std::process::Stdio;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::JobObjects::IsProcessInJob;
    use windows_sys::Win32::System::Threading::{
        CREATE_NO_WINDOW, CreateProcessW, DeleteProcThreadAttributeList,
        EXTENDED_STARTUPINFO_PRESENT, InitializeProcThreadAttributeList, OpenProcess,
        PROC_THREAD_ATTRIBUTE_PARENT_PROCESS, PROCESS_INFORMATION,
        PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, STARTUPINFOEXW,
        TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
    };

    fn system(program: &str) -> std::path::PathBuf {
        crate::update::system_directory()
            .expect("system folder")
            .join(program)
    }

    /// `cmd` that starts `ping` as its child, which waits for two minutes.
    fn parent_of_a_ping() -> Command {
        let mut c = Command::new(system("cmd.exe"));
        c.args(["/d", "/c"])
            .arg(system("PING.EXE"))
            .args(["-n", "120", "127.0.0.1"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        c
    }

    /// A process the test holds a handle to; dropping it ends that process if it still runs.
    struct Held(HANDLE);

    impl Held {
        fn ends_within(&self, limit: Duration) -> bool {
            // SAFETY: the handle is open.
            let w = unsafe { WaitForSingleObject(self.0, limit.as_millis() as u32) };
            assert!(w == WAIT_OBJECT_0 || w == WAIT_TIMEOUT, "wait failed: {w}");
            w == WAIT_OBJECT_0
        }
    }

    impl Drop for Held {
        fn drop(&mut self) {
            // SAFETY: the handle is this test's own and closed once.
            unsafe {
                TerminateProcess(self.0, 1);
                CloseHandle(self.0);
            }
        }
    }

    /// (process id, parent process id, program name) of every process.
    fn processes() -> Vec<(u32, u32, String)> {
        let mut out = Vec::new();
        // SAFETY: as in `resume`, for processes.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            assert!(snapshot != INVALID_HANDLE_VALUE);
            let mut e: PROCESSENTRY32W = std::mem::zeroed();
            e.dwSize = size_of::<PROCESSENTRY32W>() as u32;
            let mut more = Process32FirstW(snapshot, &mut e);
            while more != 0 {
                let len = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(0);
                out.push((
                    e.th32ProcessID,
                    e.th32ParentProcessID,
                    String::from_utf16_lossy(&e.szExeFile[..len]),
                ));
                more = Process32NextW(snapshot, &mut e);
            }
            CloseHandle(snapshot);
        }
        out
    }

    /// Is `process` in `job`? Asked of Windows, not worked out from ids.
    fn in_job(process: HANDLE, job: &Job) -> bool {
        let mut inside = 0;
        // SAFETY: both handles are open.
        unsafe { IsProcessInJob(process, job.0, &mut inside) != 0 && inside != 0 }
    }

    /// The `ping` that `parent` started. `parent` is a child whose handle the caller holds, and is in `job`. A parent id alone does not make
    /// a process this test's own, so only a member of the job is taken: nothing else is ever ended.
    fn ping_in_job(job: &Job, parent: u32) -> Held {
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            for (pid, pp, name) in processes() {
                if pp != parent || !name.eq_ignore_ascii_case("ping.exe") {
                    continue;
                }
                // SAFETY: the returned handle is checked, and closed below unless it is kept.
                let h = unsafe {
                    OpenProcess(
                        PROCESS_SYNCHRONIZE | PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
                        0,
                        pid,
                    )
                };
                if h.is_null() {
                    continue;
                }
                if in_job(h, job) {
                    return Held(h);
                }
                // SAFETY: opened above and not kept.
                unsafe {
                    CloseHandle(h);
                }
            }
            assert!(Instant::now() < until, "the grandchild did not start");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// A `ping` whose recorded parent is `parent`, started directly by the test: it is not in any job that `parent` enters later.
    fn ping_with_parent(parent: &Child) -> (u32, Held) {
        let program = system("PING.EXE");
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let application = wide(program.to_str().expect("path"));
        let mut line = wide(&format!("\"{}\" -n 120 127.0.0.1", program.display()));
        let parent_handle: HANDLE = parent.as_raw_handle();
        // SAFETY: the attribute list lives in `room` until it is deleted; `parent_handle` outlives the call that reads it.
        unsafe {
            let mut size = 0usize;
            InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size);
            let mut room = vec![0u64; size.div_ceil(8)];
            let list = room.as_mut_ptr().cast();
            assert!(InitializeProcThreadAttributeList(list, 1, 0, &mut size) != 0);
            assert!(
                UpdateProcThreadAttribute(
                    list,
                    0,
                    PROC_THREAD_ATTRIBUTE_PARENT_PROCESS as usize,
                    std::ptr::from_ref(&parent_handle).cast(),
                    size_of::<HANDLE>(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                ) != 0
            );
            let mut start: STARTUPINFOEXW = std::mem::zeroed();
            start.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
            start.lpAttributeList = list;
            let mut made: PROCESS_INFORMATION = std::mem::zeroed();
            let ok = CreateProcessW(
                application.as_ptr(),
                line.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW,
                std::ptr::null(),
                std::ptr::null(),
                &start.StartupInfo,
                &mut made,
            );
            let error = io::Error::last_os_error();
            DeleteProcThreadAttributeList(list);
            assert!(ok != 0, "start the outsider: {error}");
            CloseHandle(made.hThread);
            (made.dwProcessId, Held(made.hProcess))
        }
    }

    #[test]
    fn the_job_ends_the_grandchild_and_not_a_process_that_only_names_the_same_parent() {
        let job = Job::new(true).unwrap();
        let mut command = parent_of_a_ping();
        command.creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW);
        let mut child = command.spawn().unwrap();
        // while the child is not yet in the job: a process that Windows lists as its child
        let (outsider_id, outsider) = ping_with_parent(&child);
        job.assign(&child).unwrap();
        resume(&child).unwrap();
        assert!(
            processes()
                .iter()
                .any(|(pid, pp, _)| *pid == outsider_id && *pp == child.id()),
            "the outsider names the child as its parent"
        );
        assert!(!in_job(outsider.0, &job));
        let grandchild = ping_in_job(&job, child.id());

        job.end();

        assert!(grandchild.ends_within(Duration::from_secs(10)));
        child.wait().unwrap();
        assert!(
            !outsider.ends_within(Duration::from_secs(1)),
            "a process outside the job lives on"
        );
    }

    #[test]
    fn dropping_a_job_that_kills_on_close_ends_the_grandchild() {
        let (mut child, job) = Job::spawn(&mut parent_of_a_ping(), CREATE_NO_WINDOW, true).unwrap();
        let grandchild = ping_in_job(&job, child.id());
        drop(job);
        assert!(grandchild.ends_within(Duration::from_secs(10)));
        child.wait().unwrap();
    }

    #[test]
    fn a_job_without_kill_on_close_leaves_its_processes_when_dropped() {
        let (mut child, job) =
            Job::spawn(&mut parent_of_a_ping(), CREATE_NO_WINDOW, false).unwrap();
        let grandchild = ping_in_job(&job, child.id());
        drop(job);
        assert!(!grandchild.ends_within(Duration::from_secs(1)));
        drop(grandchild);
        child.wait().unwrap();
    }

    /// What `doctor` runs for a script: on time out the program the script started ends too. The `ping` holds the file open, which can only
    /// be removed once it is gone.
    #[test]
    fn a_script_that_takes_too_long_is_ended_with_its_program() {
        let file = std::env::temp_dir().join(format!("stonewave-job-{}.txt", std::process::id()));
        let mut command = Command::new(system("cmd.exe"));
        command
            .args(["/d", "/c"])
            .arg(system("PING.EXE"))
            .args(["-n", "30", "127.0.0.1", ">"])
            .arg(&file);
        assert!(crate::doctor::output_within(command, Duration::from_secs(2), true).is_none());
        assert!(file.exists(), "the program had started");
        let until = Instant::now() + Duration::from_secs(10);
        while std::fs::remove_file(&file).is_err() {
            assert!(Instant::now() < until, "something still holds the file");
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    #[test]
    fn no_place_ends_processes_by_following_parent_ids() {
        fn look(folder: &std::path::Path) {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    look(&path);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    let source = std::fs::read_to_string(&path).unwrap();
                    assert!(!source.contains("\"/T\""), "{}", path.display());
                }
            }
        }
        look(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"));
    }
}
