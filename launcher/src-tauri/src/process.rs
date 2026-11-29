use std::io;
use std::process::{Child, Command, ExitStatus};

pub struct ManagedChild {
    #[cfg(windows)]
    job: windows::Job,
    child: Child,
}

impl ManagedChild {
    pub fn spawn(command: &mut Command) -> io::Result<Self> {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

            let job = windows::Job::new()?;
            let mut child = command.creation_flags(CREATE_NO_WINDOW).spawn()?;
            if let Err(error) = job.assign(&child) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
            Ok(Self { job, child })
        }
        #[cfg(not(windows))]
        {
            command.spawn().map(|child| Self { child })
        }
    }

    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        let status = self.child.try_wait()?;
        #[cfg(windows)]
        if status.is_some() && self.job.has_active_processes()? {
            return Ok(None);
        }
        Ok(status)
    }

    pub fn stop(&mut self) -> io::Result<()> {
        #[cfg(windows)]
        self.job.terminate()?;
        #[cfg(not(windows))]
        self.child.kill()?;
        self.child.wait().map(|_| ())
    }
}

#[cfg(windows)]
mod windows {
    use std::io;
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;
    use std::ptr;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
        QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
    };

    // Keep the shader warm-up workers and title relaunches within the run's lifetime.
    pub struct Job(HANDLE);

    impl Job {
        pub fn new() -> io::Result<Self> {
            // SAFETY: Null arguments create an unnamed job with a non-inheritable handle.
            let handle = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = Self(handle);
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            // SAFETY: The information class, structure and size agree and job owns a valid handle.
            let ok = unsafe {
                SetInformationJobObject(
                    job.0,
                    JobObjectExtendedLimitInformation,
                    ptr::from_ref(&limits).cast(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            check(ok)?;
            Ok(job)
        }

        pub fn assign(&self, child: &Child) -> io::Result<()> {
            // SAFETY: Both process and job handles are valid for the duration of this call.
            check(unsafe { AssignProcessToJobObject(self.0, child.as_raw_handle()) })
        }

        pub fn terminate(&self) -> io::Result<()> {
            // SAFETY: This job handle is owned by self.
            check(unsafe { TerminateJobObject(self.0, 1) })
        }

        pub fn has_active_processes(&self) -> io::Result<bool> {
            let mut accounting = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
            // SAFETY: The information class, structure and size agree and job owns a valid handle.
            let ok = unsafe {
                QueryInformationJobObject(
                    self.0,
                    JobObjectBasicAccountingInformation,
                    ptr::from_mut(&mut accounting).cast(),
                    size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                    ptr::null_mut(),
                )
            };
            check(ok)?;
            Ok(accounting.ActiveProcesses > 0)
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            // SAFETY: This is the only owning reference to the job handle.
            unsafe { CloseHandle(self.0) };
        }
    }

    fn check(ok: i32) -> io::Result<()> {
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
}
