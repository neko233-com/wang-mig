//! Win64 native test images only. Admission must precede even loader execution.
//! No PID lookup, post-spawn assignment, task-domain claims or shell fallback.
use std::ffi::OsStr;
use std::io;
use std::mem::{size_of, size_of_val};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::ExitStatusExt;
use std::path::Path;
use std::process::ExitStatus;
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    SetHandleInformation, ERROR_BROKEN_PIPE, ERROR_INSUFFICIENT_BUFFER, ERROR_MORE_DATA,
    GENERIC_READ, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::JobObjects::{
    CreateJobObjectW, IsProcessInJob, JobObjectBasicAccountingInformation,
    JobObjectBasicProcessIdList, JobObjectExtendedLimitInformation, QueryInformationJobObject,
    SetInformationJobObject, TerminateJobObject, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
    JOBOBJECT_BASIC_PROCESS_ID_LIST, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::Pipes::{CreatePipe, PeekNamedPipe};
use windows_sys::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess,
    InitializeProcThreadAttributeList, ResumeThread, UpdateProcThreadAttribute,
    WaitForSingleObject, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, DETACHED_PROCESS,
    EXTENDED_STARTUPINFO_PRESENT, LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION,
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST, STARTF_USESTDHANDLES,
    STARTUPINFOEXW,
};

const CLEANUP: Duration = Duration::from_secs(2);
const NESTED_GIT_DRAIN: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(2);
const NATIVE_TEST_STREAM_BYTES: usize = 1024 * 1024;

pub(super) struct Capture {
    pub status: Option<ExitStatus>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub issues: Vec<String>,
}

struct OwnedCapture {
    capture: Capture,
    #[cfg(test)]
    matrix_stock: Option<MatrixStockWitness>,
}

#[cfg(test)]
pub(super) struct MatrixStockWitness {
    pub pid: u32,
    pub birth_filetime: u64,
    pub image: std::path::PathBuf,
    pub exit: i32,
    pub stdout_eof: bool,
    pub stderr_eof: bool,
    pub active: u32,
}

#[cfg(test)]
fn stock_at_creation(job: &Job, process: &OwnedHandle, root: u32, expected: &Path)
    -> io::Result<(u64, std::path::PathBuf)>
{
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{GetProcessId, GetProcessTimes, QueryFullProcessImageNameW};
    let mut image = vec![0u16; 32768];
    let mut len = image.len() as u32;
    let mut member = 0;
    let mut created = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let mut exit = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let mut kernel = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let mut user = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let handle = process.as_raw_handle();
    // SAFETY: use only the owned suspended root and already assigned Job handles.
    unsafe {
        check(IsProcessInJob(handle, job.0.as_raw_handle(), &mut member))?;
        if member == 0 || root == 0 || GetProcessId(handle) != root || job.active()? != 1 {
            return Err(io::Error::other("stock root is not the sole at-create Job member"));
        }
        check(QueryFullProcessImageNameW(handle, 0, image.as_mut_ptr(), &mut len))?;
        check(GetProcessTimes(handle, &mut created, &mut exit, &mut kernel, &mut user))?;
    }
    if len == 0 || len as usize >= image.len() {
        return Err(io::Error::other("stock process image path exceeded its bounded buffer"));
    }
    let path = std::path::PathBuf::from(OsString::from_wide(&image[..len as usize]));
    let birth = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
    if !expected.is_absolute() || path.as_os_str() != expected.as_os_str() || birth == 0 {
        return Err(io::Error::other("suspended image did not identify the exact bound stock path"));
    }
    Ok((birth, path))
}

fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

struct Job(OwnedHandle);

impl Job {
    fn new(one_process: bool) -> io::Result<Self> {
        // SAFETY: unnamed, non-inheritable and owned by this file alone.
        unsafe {
            let raw = CreateJobObjectW(null(), null());
            if raw.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = Self(OwnedHandle::from_raw_handle(raw));
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if one_process {
                limits.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
                limits.BasicLimitInformation.ActiveProcessLimit = 1;
            }
            check(SetInformationJobObject(
                raw,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            ))?;
            Ok(job)
        }
    }

    fn active(&self) -> io::Result<u32> {
        let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        // SAFETY: class and output buffer match; the job remains open.
        unsafe {
            check(QueryInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                (&raw mut info).cast(),
                size_of_val(&info) as u32,
                null_mut(),
            ))?;
        }
        Ok(info.ActiveProcesses)
    }

    // The root's process handle may be signaled just before its Job accounting
    // retires. One slot suffices: two or more members imply a non-root, and
    // zero or just the original PID still has to cross the zero-active fence.
    fn has_descendant(&self, root_id: u32) -> io::Result<bool> {
        if self.active()? == 0 {
            return Ok(false);
        }
        let mut list = JOBOBJECT_BASIC_PROCESS_ID_LIST::default();
        // SAFETY: one-element ABI buffer; never index a partial result. IDs
        // are compared within this Job only and never used to open handles.
        let ok = unsafe {
            QueryInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectBasicProcessIdList,
                (&raw mut list).cast(),
                size_of_val(&list) as u32,
                null_mut(),
            )
        };
        if ok == 0 {
            let e = io::Error::last_os_error();
            return if e.raw_os_error() == Some(ERROR_MORE_DATA as i32) {
                Ok(true)
            } else {
                Err(e)
            };
        }
        Ok(match list.NumberOfProcessIdsInList {
            0 => false,
            1 => list.ProcessIdList[0] != root_id as usize,
            _ => true,
        })
    }

    fn terminate(&self) -> io::Result<()> {
        // SAFETY: never called with a parent, a shared job or a reopened process.
        check(unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) })
    }
}

struct Stream {
    reader: OwnedHandle,
    bytes: Vec<u8>,
    done: bool,
    name: &'static str,
    limit: Option<usize>,
    overflowed: bool,
}

impl Stream {
    fn pipe(name: &'static str, limit: Option<usize>) -> io::Result<(Self, OwnedHandle)> {
        let (mut read, mut write) = (null_mut(), null_mut());
        // SAFETY: successful CreatePipe returns two distinct owned handles.
        unsafe {
            check(CreatePipe(&mut read, &mut write, null(), 0))?;
            Ok((
                Self {
                    reader: OwnedHandle::from_raw_handle(read),
                    bytes: Vec::new(),
                    done: false,
                    name,
                    limit,
                    overflowed: false,
                },
                OwnedHandle::from_raw_handle(write),
            ))
        }
    }

    // One reader per pipe. Read only bytes already present, at most one chunk
    // per turn so a noisy stream cannot starve its peer or the deadline.
    fn pump(&mut self, buf: &mut [u8]) -> io::Result<bool> {
        if self.done {
            return Ok(false);
        }
        let mut available = 0;
        let raw = self.reader.as_raw_handle();
        // SAFETY: query only; no data buffer is passed to PeekNamedPipe.
        if unsafe { PeekNamedPipe(raw, null_mut(), 0, null_mut(), &mut available, null_mut()) } == 0
        {
            let error = io::Error::last_os_error();
            self.done = true;
            return if error.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) {
                Ok(false)
            } else {
                Err(error)
            };
        }
        if available == 0 {
            return Ok(false);
        }
        let len = available.min(buf.len() as u32);
        let mut read = 0;
        // SAFETY: len is within buf, and this non-inheritable reader is exclusive.
        if unsafe { ReadFile(raw, buf.as_mut_ptr(), len, &mut read, null_mut()) } == 0 {
            self.done = true;
            return Err(io::Error::last_os_error());
        }
        if read == 0 {
            self.done = true;
            return Err(io::Error::other("empty read after nonempty pipe peek"));
        }
        let count = read as usize;
        let keep = self.limit.map_or(count, |limit| count.min(limit.saturating_sub(self.bytes.len())));
        self.bytes.extend_from_slice(&buf[..keep]);
        if keep < count && !std::mem::replace(&mut self.overflowed, true) {
            // Refuse this file once. Never mark the pipe closed here: reap
            // still discards excess bytes and waits for actual EOF on both.
            return Err(io::Error::other(format!(
                "native {} capture exceeded {} bytes", self.name, self.bytes.len()
            )));
        }
        Ok(true)
    }
}

struct Attributes(LPPROC_THREAD_ATTRIBUTE_LIST);

impl Drop for Attributes {
    fn drop(&mut self) {
        // SAFETY: dropped before the backing allocation and both handle arrays.
        unsafe { DeleteProcThreadAttributeList(self.0) };
    }
}

fn wide(s: &OsStr) -> io::Result<Vec<u16>> {
    let mut w: Vec<_> = s.encode_wide().collect();
    if w.contains(&0) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "embedded NUL"));
    }
    w.push(0);
    Ok(w)
}

// Test harness only: after Job admission + resume, publish the root PID and
// each pipe's ordered byte prefix. A stop request may affect only this Job.
#[cfg(test)]
pub(super) type WatchPoll<'a> = dyn FnMut(u32, bool, &[u8], &[u8]) -> io::Result<bool> + 'a;

pub(super) struct Image<'a> {
    pub exe: &'a Path,
    // The CLI always runs the image directly with inherited cwd/environment.
    // The bounded integration harness also runs the CLI through this creator.
    pub tail: &'a str,
    pub cwd: Option<&'a Path>,
    pub environment: Option<&'a [u16]>,
    // Only the offline CLI fixture supervises nested Git commands. Generated
    // test images must still outlive all of their descendants.
    #[cfg(test)]
    pub nested_git: bool,
    #[cfg(test)]
    pub watch: Option<&'a mut WatchPoll<'a>>,
}

impl<'a> Image<'a> {
    pub fn new(exe: &'a Path) -> Self {
        Self {
            exe,
            tail: "",
            cwd: None,
            environment: None,
            #[cfg(test)]
            nested_git: false,
            #[cfg(test)]
            watch: None,
        }
    }

    fn create(
        &self,
        job: &Job,
        out: OwnedHandle,
        err: OwnedHandle,
    ) -> io::Result<(OwnedHandle, OwnedHandle, u32)> {
        let exe = std::path::absolute(self.exe)?;
        let app = wide(exe.as_os_str())?;
        let mut command = std::ffi::OsString::from("\"");
        command.push(exe);
        command.push("\"");
        if !self.tail.is_empty() {
            command.push(" ");
            command.push(self.tail);
        }
        let mut command = wide(&command)?;
        let cwd = self.cwd.map(|path| wide(path.as_os_str())).transpose()?;
        if self
            .environment
            .is_some_and(|block| !block.ends_with(&[0, 0]))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid environment block",
            ));
        }

        // SAFETY: NUL is a fixed device; no caller-supplied file or console input.
        let input = unsafe {
            let raw = CreateFileW(
                windows_sys::core::w!("NUL"),
                GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            );
            if raw == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            OwnedHandle::from_raw_handle(raw)
        };
        let stdio = [
            input.as_raw_handle(),
            out.as_raw_handle(),
            err.as_raw_handle(),
        ];
        let jobs = [job.0.as_raw_handle()];
        let mut size = 0;
        // SAFETY: size probe takes a null list and reports ERROR_INSUFFICIENT_BUFFER.
        unsafe { InitializeProcThreadAttributeList(null_mut(), 2, 0, &mut size) };
        let last = io::Error::last_os_error();
        if size == 0 || last.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32) {
            return Err(last);
        }
        let mut storage = vec![0usize; size.div_ceil(size_of::<usize>())];
        let list = storage.as_mut_ptr().cast();
        // SAFETY: the aligned buffer, arrays, handles and UTF-16 strings outlive
        // the call. The attribute guard is installed only after initialization.
        unsafe {
            check(InitializeProcThreadAttributeList(list, 2, 0, &mut size))?;
            let attrs = Attributes(list);
            for h in stdio {
                check(SetHandleInformation(
                    h,
                    HANDLE_FLAG_INHERIT,
                    HANDLE_FLAG_INHERIT,
                ))?;
            }
            for (kind, handles) in [
                (PROC_THREAD_ATTRIBUTE_JOB_LIST, jobs.as_slice()),
                (PROC_THREAD_ATTRIBUTE_HANDLE_LIST, stdio.as_slice()),
            ] {
                check(UpdateProcThreadAttribute(
                    attrs.0,
                    0,
                    kind as usize,
                    handles.as_ptr().cast(),
                    size_of_val(handles),
                    null_mut(),
                    null(),
                ))?;
            }
            let mut start = STARTUPINFOEXW::default();
            start.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
            start.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            start.StartupInfo.hStdInput = stdio[0];
            start.StartupInfo.hStdOutput = stdio[1];
            start.StartupInfo.hStdError = stdio[2];
            start.lpAttributeList = attrs.0;
            let mut pi = PROCESS_INFORMATION::default();
            // CREATE_NO_WINDOW can allocate a hidden console host that
            // outlives even a program that never spawns. Do not create a
            // console at all; STARTF_USESTDHANDLES still routes all stdio.
            // DETACHED_PROCESS does not opt out of the Job.
            check(CreateProcessW(
                app.as_ptr(),
                command.as_mut_ptr(),
                null(),
                null(),
                1,
                EXTENDED_STARTUPINFO_PRESENT
                    | CREATE_SUSPENDED
                    | DETACHED_PROCESS
                    | CREATE_UNICODE_ENVIRONMENT,
                self.environment.map_or(null(), |b| b.as_ptr().cast()),
                cwd.as_ref().map_or(null(), |s| s.as_ptr()),
                &start.StartupInfo,
                &mut pi,
            ))?;
            Ok((
                OwnedHandle::from_raw_handle(pi.hProcess),
                OwnedHandle::from_raw_handle(pi.hThread),
                pi.dwProcessId,
            ))
        }
    }

    #[cfg(test)]
    pub fn capture_matrix_stock(self, budget: Duration) -> io::Result<(Capture, MatrixStockWitness)> {
        if self.nested_git || self.watch.is_some() || self.cwd.is_none() || self.environment.is_none() {
            return Err(io::Error::other("stock matrix child requires isolated simple ownership"));
        }
        let result = self.capture_owned(Some(budget), true, None)?;
        let witness = result.matrix_stock
            .ok_or_else(|| io::Error::other(format!("stock child evidence refused: {:?}", result.capture.issues)))?;
        Ok((result.capture, witness))
    }

    #[cfg(test)]
    pub fn capture(self, budget: Option<Duration>) -> io::Result<Capture> {
        self.capture_owned(budget, false, None).map(|result| result.capture)
    }

    pub fn capture_native_test(self, budget: Duration) -> io::Result<Capture> {
        self.capture_native_test_with_limits(budget, NATIVE_TEST_STREAM_BYTES)
    }

    pub(super) fn capture_native_test_with_limits(self, budget: Duration, stream_bytes: usize) -> io::Result<Capture> {
        self.capture_owned(Some(budget), false, Some(stream_bytes)).map(|result| result.capture)
    }

    fn capture_owned(
        self, budget: Option<Duration>, matrix_stock: bool, stream_bytes: Option<usize>,
    ) -> io::Result<OwnedCapture> {
        let job = Job::new(matrix_stock)?;
        let (stdout, out) = Stream::pipe("stdout", stream_bytes)?;
        let (stderr, err) = Stream::pipe("stderr", stream_bytes)?;
        let (process, thread, root_id) = self.create(&job, out, err)?;
        // No parent copy of a write handle survives create(). From this point
        // on every error is a supervised outcome, not a lost partial capture.
        let mut child = Running {
            job,
            process,
            stdout,
            stderr,
            buf: vec![0; 64 * 1024],
            #[cfg(test)]
            nested_git: self.nested_git,
        };
        let mut issues = Vec::new();
        #[cfg(test)]
        let watching = self.watch.is_some();
        #[cfg(test)]
        let start = if matrix_stock {
            Some(stock_at_creation(&child.job, &child.process, root_id, self.exe))
        } else {
            None
        };
        #[cfg(test)]
        let driven = match &start {
            Some(Err(e)) => Err(io::Error::other(e.to_string())),
            _ => child.drive(thread, root_id, budget, self.watch),
        };
        #[cfg(not(test))]
        let driven = child.drive(thread, root_id, budget);
        if let Err(e) = driven {
            issues.push(e.to_string());
            if let Err(e) = child.job.terminate() {
                issues.push(format!("cannot terminate owned Job: {e}"));
            }
        }
        let status = child.reap(&mut issues);
        #[cfg(test)]
        if watching {
            eprintln!("watch-fixture pid={root_id} exit={:?} stdout_eof={} stderr_eof={} active={:?} issues={issues:?}",
                status.as_ref().and_then(ExitStatus::code), child.stdout.done, child.stderr.done,
                child.job.active());
        }
        #[cfg(test)]
        if self.nested_git {
            eprintln!("git-fixture pid={root_id} exit={:?} stdout_eof={} stderr_eof={} active={:?} issues={issues:?}",
                status.as_ref().and_then(ExitStatus::code), child.stdout.done, child.stderr.done,
                child.job.active());
        }
        #[cfg(test)]
        let matrix_stock = if matrix_stock {
            match (start, status.as_ref().and_then(ExitStatus::code), child.job.active()) {
                (Some(Ok((birth_filetime, image))), Some(exit), Ok(active))
                    if issues.is_empty() && child.stdout.done && child.stderr.done && active == 0 =>
                    Some(MatrixStockWitness {
                        pid: root_id, birth_filetime, image, exit,
                        stdout_eof: child.stdout.done, stderr_eof: child.stderr.done, active,
                    }),
                _ => None,
            }
        } else {
            None
        };
        Ok(OwnedCapture {
            #[cfg(test)]
            matrix_stock,
            capture: Capture {
                status,
                stdout: child.stdout.bytes,
                stderr: child.stderr.bytes,
                issues,
            },
        })
    }
}

struct Running {
    job: Job,
    process: OwnedHandle,
    stdout: Stream,
    stderr: Stream,
    buf: Vec<u8>,
    #[cfg(test)]
    nested_git: bool,
}

impl Running {
    fn exited(&self) -> io::Result<bool> {
        // SAFETY: this is the original process handle, not a PID lookup.
        match unsafe { WaitForSingleObject(self.process.as_raw_handle(), 0) } {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            _ => Err(io::Error::last_os_error()),
        }
    }

    fn pump(&mut self) -> io::Result<bool> {
        let out = self.stdout.pump(&mut self.buf)?;
        let err = self.stderr.pump(&mut self.buf)?;
        Ok(out || err)
    }

    fn drive(
        &mut self,
        thread: OwnedHandle,
        root_id: u32,
        budget: Option<Duration>,
        #[cfg(test)] mut watch: Option<&mut WatchPoll<'_>>,
    ) -> io::Result<()> {
        let mut member = 0;
        let start;
        // SAFETY: both are live handles obtained for this invocation. Never
        // resume a process unless its Job was already assigned at creation.
        unsafe {
            check(IsProcessInJob(
                self.process.as_raw_handle(),
                self.job.0.as_raw_handle(),
                &mut member,
            ))?;
            if member == 0 {
                return Err(io::Error::other("missing native test Job membership"));
            }
            match ResumeThread(thread.as_raw_handle()) {
                1 => start = Instant::now(),
                u32::MAX => return Err(io::Error::last_os_error()),
                _ => return Err(io::Error::other("unexpected primary thread suspend count")),
            }
        }
        drop(thread);
        while !self.exited()? {
            if let Some(limit) = budget {
                if start.elapsed() >= limit {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        format!("native execution timed out after {} ms", limit.as_millis()),
                    ));
                }
            }
            #[cfg(test)]
            if let Some(poll) = &mut watch {
                if poll(root_id, false, &self.stdout.bytes, &self.stderr.bytes)? {
                    return self.job.terminate(); // still followed by reap()
                }
            }
            if !self.pump()? {
                std::thread::sleep(
                    budget.map_or(POLL, |d| POLL.min(d.saturating_sub(start.elapsed()))),
                );
            }
        }
        #[cfg(test)]
        if let Some(poll) = &mut watch {
            // Include even a fast natural exit in the startup handshake.
            poll(root_id, true, &self.stdout.bytes, &self.stderr.bytes)?;
        }
        #[cfg(test)]
        if self.nested_git {
            // Dependency checks own nested Git processes. Bound this one drain by
            // BOTH the original execution deadline and a bounded cap. Parallel
            // test load can leave several short Git helpers still retiring.
            let drain = Instant::now();
            let at_exit = self.job.active()?;
            let limit = budget.unwrap_or(NESTED_GIT_DRAIN);
            loop {
                let left = limit.saturating_sub(start.elapsed())
                    .min(NESTED_GIT_DRAIN.saturating_sub(drain.elapsed()));
                if left.is_zero() {
                    return Err(io::Error::new(io::ErrorKind::TimedOut,
                        format!("nested Git drain timed out (active at root: {at_exit})")));
                }
                if self.job.active()? == 0 && self.stdout.done && self.stderr.done {
                    break;
                }
                if !self.pump()? {
                    std::thread::sleep(POLL.min(left));
                }
            }
            eprintln!("git-fixture pid={root_id} active_at_root={at_exit} drain_ms={}", drain.elapsed().as_millis());
        }
        // Do not wait on EOF behind a surviving writer. The file owns all
        // descendants and the generated image is required to outlive them.
        if self.job.has_descendant(root_id)? {
            return Err(io::Error::other(
                "native image exited with live descendants",
            ));
        }
        Ok(())
    }

    fn reap(&mut self, issues: &mut Vec<String>) -> Option<ExitStatus> {
        let start = Instant::now();
        let mut status = None;
        loop {
            let progress = match self.pump() {
                Ok(read) => read,
                Err(e) => {
                    issues.push(format!("incomplete native capture: {e}"));
                    true // service the peer and drain any retained-prefix overflow
                }
            };
            if status.is_none() && matches!(self.exited(), Ok(true)) {
                let mut code = 0;
                // SAFETY: process is signaled, so even exit code 259 is valid.
                if unsafe { GetExitCodeProcess(self.process.as_raw_handle(), &mut code) } != 0 {
                    status = Some(ExitStatus::from_raw(code));
                }
            }
            let active = self.job.active();
            if status.is_some() && matches!(active, Ok(0)) && self.stdout.done && self.stderr.done {
                break;
            }
            if start.elapsed() >= CLEANUP {
                issues.push(format!(
                    "native cleanup incomplete: active={active:?}, stdout closed={}, stderr closed={}",
                    self.stdout.done, self.stderr.done,
                ));
                break;
            }
            if !progress {
                std::thread::sleep(POLL);
            }
        }
        status
    }
}
