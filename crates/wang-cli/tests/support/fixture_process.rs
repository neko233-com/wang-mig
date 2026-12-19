//! Bound only the process tree owned by this fixture, not other Wang jobs.
use std::{
    ffi::c_void,
    fs,
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle},
        process::CommandExt,
    },
    process::{Child, Command, Output, Stdio},
    ptr,
    time::{Duration, Instant},
};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateJobObjectW(attributes: *const c_void, name: *const u16) -> RawHandle;
    fn AssignProcessToJobObject(job: RawHandle, process: RawHandle) -> i32;
    fn TerminateJobObject(job: RawHandle, code: u32) -> i32;
}

struct FixtureProcess {
    job: OwnedHandle,
    child: Child,
}

impl Drop for FixtureProcess {
    fn drop(&mut self) {
        // SAFETY: this is our private unnamed job; both handles stay live here.
        // Closing a job alone would not stop a nested native test image.
        unsafe { TerminateJobObject(self.job.as_raw_handle(), 1) };
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

pub fn run(command: &mut Command) -> Output {
    let dir = command
        .get_current_dir()
        .expect("exclusive scratch directory");
    // Capture to files so even a verbose failure cannot saturate a pipe and
    // keep the process blocked while the parent enforces its deadline.
    let out = dir.join("fixture.stdout");
    let err = dir.join("fixture.stderr");
    // SAFETY: null means no inheritance, no shared name. A successful call
    // returns a fresh handle which is moved exactly once to OwnedHandle.
    let job = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
    assert!(
        !job.is_null(),
        "create fixture job: {}",
        std::io::Error::last_os_error()
    );
    let job = unsafe { OwnedHandle::from_raw_handle(job) };
    let child = command
        .creation_flags(0x0800_0000)
        .stdin(Stdio::null())
        .stdout(fs::File::create(&out).unwrap())
        .stderr(fs::File::create(&err).unwrap())
        .spawn()
        .unwrap();
    let mut owned = FixtureProcess { job, child };
    let assign_until = Instant::now() + Duration::from_secs(2);
    loop {
        // SAFETY: the process handle comes directly from this spawn, never a
        // PID lookup.
        let assigned = unsafe {
            AssignProcessToJobObject(owned.job.as_raw_handle(), owned.child.as_raw_handle())
        };
        if assigned != 0 {
            break;
        }
        let err = std::io::Error::last_os_error();
        // A tiny fixture can already be terminating, where assignment is
        // refused even though the child needs no job membership. Polling also
        // covers the short window before its exit status becomes observable.
        if owned.child.try_wait().unwrap().is_some() {
            break;
        }
        assert!(
            Instant::now() < assign_until,
            "assign fixture job: {err}"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    let deadline = Instant::now() + Duration::from_secs(45);
    let status = loop {
        if let Some(status) = owned.child.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "fixture timed out: {command:?}");
        std::thread::sleep(Duration::from_millis(5));
    };
    drop(owned);
    Output {
        status,
        stdout: fs::read(out).unwrap(),
        stderr: fs::read(err).unwrap(),
    }
}
