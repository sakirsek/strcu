//! The Windows service: how Windows starts, watches and stops StrCu, and the worker it runs as SYSTEM in the
//! session on the physical screen (svc.rs keeps it running).

use std::ffi::OsString;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Security::{
    DuplicateTokenEx, SECURITY_ATTRIBUTES, SecurityIdentification, SetTokenInformation, TOKEN_ALL_ACCESS, TOKEN_DUPLICATE,
    TOKEN_QUERY, TokenPrimary, TokenSessionId,
};
use windows::Win32::System::RemoteDesktop::WTSGetActiveConsoleSessionId;
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW, GetCurrentProcess, OpenProcessToken,
    PROCESS_INFORMATION, STARTUPINFOW, TerminateProcess, WaitForSingleObject,
};
use windows::core::PWSTR;
use windows_service::service::{
    ServiceAccess, ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus, ServiceType,
};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult, ServiceStatusHandle};
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};
use windows_service::{define_windows_service, service_dispatcher};

use crate::sys::service::State;

/// Hands this process to the service controller, which runs `svc::main`; returns when Windows stops it.
pub fn run() -> Result<()> {
    service_dispatcher::start(crate::brand::KEY, ffi_service_main)?;
    Ok(())
}

define_windows_service!(ffi_service_main, service_main);

fn service_main(_args: Vec<OsString>) {
    crate::svc::main();
}

/// What Windows tells the running service, and what the service tells Windows.
pub struct Control {
    events: Receiver<Event>,
    status: ServiceStatusHandle,
}

enum Event {
    Stop,
    SessionChange,
}

impl Control {
    /// Listens to Windows from here on, and tells it the service is running.
    pub fn register() -> Result<Control> {
        let (tx, events) = mpsc::channel::<Event>();
        let handler = move |control| match control {
            ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
            ServiceControl::Stop => {
                let _ = tx.send(Event::Stop);
                ServiceControlHandlerResult::NoError
            }
            // Signing in or out, locking, switching users: the screen may belong to another session now
            ServiceControl::SessionChange(_) => {
                let _ = tx.send(Event::SessionChange);
                ServiceControlHandlerResult::NoError
            }
            _ => ServiceControlHandlerResult::NotImplemented,
        };
        let status = service_control_handler::register(crate::brand::KEY, handler)?;
        let control = Control { events, status };
        control.report(ServiceState::Running, ServiceControlAccept::STOP | ServiceControlAccept::SESSION_CHANGE)?;
        Ok(control)
    }

    fn report(&self, state: ServiceState, accepted: ServiceControlAccept) -> Result<()> {
        self.status.set_service_status(ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state: state,
            controls_accepted: accepted,
            exit_code: ServiceExitCode::Win32(0),
            checkpoint: 0,
            wait_hint: Duration::default(),
            process_id: None,
        })?;
        Ok(())
    }

    /// Waits up to `wait`, less when something happens to the sessions; true when the service is to stop.
    pub fn stop_asked(&self, wait: Duration) -> bool {
        match self.events.recv_timeout(wait) {
            Ok(Event::Stop) | Err(RecvTimeoutError::Disconnected) => true,
            Ok(Event::SessionChange) | Err(RecvTimeoutError::Timeout) => false,
        }
    }

    pub fn stopped(self) -> Result<()> {
        self.report(ServiceState::Stopped, ServiceControlAccept::empty())
    }
}

/// The worker's first step. Nothing to do: it has the computer's rights itself.
pub fn enter_worker() -> Result<()> {
    Ok(())
}

/// Stops the service and the worker with it, until the next boot. The worker may, as SYSTEM; the panel
/// password stands in front of it (ipc.rs). Without a service (a worker run by hand) the caller just returns.
pub fn stop() -> Result<()> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
    match manager.open_service(crate::brand::KEY, ServiceAccess::STOP) {
        Ok(service) => {
            service.stop()?;
            Ok(())
        }
        Err(windows_service::Error::Winapi(e)) if e.raw_os_error() == Some(1060) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// What Windows says about the service, or `None` when it is not installed; anybody may ask.
pub fn state() -> Option<State> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT).ok()?;
    let service = manager.open_service(crate::brand::KEY, ServiceAccess::QUERY_STATUS).ok()?;
    service.query_status().ok().map(|s| match s.current_state {
        ServiceState::Running => State::Running,
        ServiceState::Stopped => State::Stopped,
        _ => State::Between,
    })
}

/// Runs `f` with the service stopped, and starts it again if it was running: for a settings change the
/// running StrCu must neither overwrite nor miss. Needs an administrator.
pub fn while_stopped<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
    let access = ServiceAccess::QUERY_STATUS | ServiceAccess::STOP | ServiceAccess::START;
    let service = match manager.open_service(crate::brand::KEY, access) {
        Ok(service) => service,
        Err(windows_service::Error::Winapi(e)) if e.raw_os_error() == Some(1060) => return f(),
        Err(e) => return Err(e.into()),
    };
    let was = service.query_status()?.current_state;
    if was != ServiceState::Stopped {
        if was != ServiceState::StopPending {
            service.stop()?;
        }
        // About as long as Windows itself gives a service to stop
        let until = Instant::now() + Duration::from_secs(30);
        while service.query_status()?.current_state != ServiceState::Stopped {
            if Instant::now() > until {
                bail!("StrCu did not stop");
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    let done = f();
    if matches!(was, ServiceState::Running | ServiceState::StartPending) {
        service.start::<&str>(&[])?;
    }
    done
}

/// Is the service installed, running or not? Only "no such service" counts as no; any other failure to ask
/// leaves it at yes, the side that trusts less.
pub fn installed() -> bool {
    let Ok(manager) = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT) else {
        return true;
    };
    !matches!(
        manager.open_service(crate::brand::KEY, ServiceAccess::QUERY_STATUS),
        Err(windows_service::Error::Winapi(e)) if e.raw_os_error() == Some(1060)
    )
}

/// The session on the physical screen, or `u32::MAX` while there is none.
pub fn console_session() -> u32 {
    unsafe { WTSGetActiveConsoleSessionId() }
}

/// The worker's process.
pub struct Worker(HANDLE);

impl Worker {
    /// Runs `strcu worker` as SYSTEM on the visible desktop of the physical screen's session, with a copy of the
    /// service's own token moved to that session.
    pub fn start(session: u32) -> Result<Worker> {
        let exe = std::env::current_exe()?;
        let mut cmd: Vec<u16> = format!("\"{}\" worker\0", exe.display()).encode_utf16().collect();
        let mut desktop: Vec<u16> = "winsta0\\default\0".encode_utf16().collect();
        unsafe {
            let mut own = HANDLE::default();
            OpenProcessToken(GetCurrentProcess(), TOKEN_DUPLICATE | TOKEN_QUERY, &mut own)?;
            let mut token = HANDLE::default();
            let duplicated =
                DuplicateTokenEx(own, TOKEN_ALL_ACCESS, None::<*const SECURITY_ATTRIBUTES>, SecurityIdentification, TokenPrimary, &mut token);
            let _ = CloseHandle(own);
            duplicated?;
            let started = (|| {
                SetTokenInformation(token, TokenSessionId, &session as *const u32 as *const _, size_of::<u32>() as u32)?;
                let si = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, lpDesktop: PWSTR(desktop.as_mut_ptr()), ..Default::default() };
                let mut pi = PROCESS_INFORMATION::default();
                CreateProcessAsUserW(
                    Some(token),
                    None,
                    Some(PWSTR(cmd.as_mut_ptr())),
                    None,
                    None,
                    false,
                    // No window on anyone's screen for a program with the computer's rights (S7 in the plan)
                    CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW,
                    None,
                    None,
                    &si,
                    &mut pi,
                )?;
                let _ = CloseHandle(pi.hThread);
                Ok::<_, windows::core::Error>(Worker(pi.hProcess))
            })();
            let _ = CloseHandle(token);
            match started {
                Ok(w) => Ok(w),
                Err(e) => bail!("{e}"),
            }
        }
    }

    pub fn has_stopped(&self) -> bool {
        unsafe { WaitForSingleObject(self.0, 0) == WAIT_OBJECT_0 }
    }

    pub fn stop(self) {
        unsafe {
            let _ = TerminateProcess(self.0, 0);
            let _ = CloseHandle(self.0);
        }
    }
}
