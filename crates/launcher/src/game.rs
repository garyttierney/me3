use std::{
    ffi::c_void,
    io, mem,
    os::windows::{
        ffi::OsStrExt,
        io::{AsHandle, AsRawHandle},
        process::{ChildExt, CommandExt},
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
};

use eyre::{eyre, Context};
use me3_env::{deserialize_from_env, serialize_into_command, TelemetryVars};
use me3_launcher_attach_protocol::{LaunchRequest, Launched};
use tracing::{info, instrument, warn};
use windows::{
    core::{s, w, Error as WinError},
    Win32::{
        Foundation::{CloseHandle, ERROR_ELEVATION_REQUIRED, HANDLE, WAIT_OBJECT_0, WIN32_ERROR},
        System::{
            Diagnostics::Debug::WriteProcessMemory,
            LibraryLoader::{GetModuleHandleW, GetProcAddress},
            Memory::{VirtualAllocEx, MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE},
            Threading::{
                CreateRemoteThread, GetThreadId, TerminateProcess, WaitForSingleObject,
                CREATE_SUSPENDED, INFINITE,
            },
        },
    },
};

use crate::{
    steam::require_steam,
    wine::{is_running_wine, UnixEnvGuard},
    LaunchResult,
};

pub struct Game {
    child: Option<Child>,
}

impl Game {
    pub fn new() -> Self {
        Self { child: None }
    }

    #[instrument(skip_all)]
    pub fn launch(&mut self, launch_request: LaunchRequest) -> LaunchResult {
        info!(?launch_request, "Received launch request");

        info!(
            "Starting game at {:?} with DLL {:?}",
            launch_request.exe, launch_request.host_dll
        );

        if launch_request.skip_steam_init {
            warn!(
                "Skipping Steam initialization, no guarantee Steam game will launch successfully"
            );
        } else {
            require_steam(&launch_request.exe)?;
        }

        let game = Game::spawn(&launch_request.exe, launch_request.argv)?;
        let injected = Game::attach(&game, launch_request.host_dll)?;

        self.child = Some(game);

        Ok(injected)
    }

    #[instrument(err, skip_all)]
    fn spawn(game_exe: &Path, args: Vec<String>) -> eyre::Result<Child> {
        let mut command = Command::new(game_exe);

        if let Some(game_dir) = game_exe.parent() {
            command.current_dir(game_dir);
        }

        let mut telemetry_vars: TelemetryVars = deserialize_from_env()?;
        telemetry_vars.trace_id = me3_telemetry::trace_id();

        info!(trace_id = ?telemetry_vars.trace_id);
        serialize_into_command(telemetry_vars, &mut command);

        command.args(args);
        command.creation_flags(CREATE_SUSPENDED.0);

        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        // Under Wine, when running the Proton steam.exe launcher wrapper, it will load the
        // steamclient DLL (which will in turn load the Linux steamclient). On successful API
        // initialization, it will set the Unix LC_ALL env var to "C", causing child process
        // (the game, or in this case the me3 launcher) Wine harnesses to use ANSI as the host
        // code page.
        //
        // This is a *very* dubious decision, since it completely breaks Wine support for non
        // ANSI paths, and is supposedly done for "game compatibility". We fix this by using
        // more dubious Proton hackery, and use an ntdll export they added to temporarily
        // unset LC_ALL.
        let _unix_env_guard = is_running_wine().then(|| {
            tracing::info!("overriding Wine host locale to support non-ANSI package paths");
            unsafe { UnixEnvGuard::new(c"LC_ALL", None) }.inspect_err(|e| {
                tracing::warn!(
                    "overriding LC_ALL failed: {e}. This may lead to packages under non-ANSI paths failing to load."
                )
            })
        });

        let child = command.spawn().map_err(|e| match e.raw_os_error().map(|i| WIN32_ERROR(i as u32)) {
            Some(ERROR_ELEVATION_REQUIRED) => eyre!(
                "Elevation is required to launch the game. Disable \"Run this program as an administrator\" and try again."
            ),
            _ => e.into()
        })?;

        Ok(child)
    }

    #[instrument(err, skip_all)]
    fn attach(game: &Child, dll_path: PathBuf) -> eyre::Result<Launched> {
        let process_id = game.id();

        let process_handle = game.as_handle();
        let process_handle = HANDLE(process_handle.as_raw_handle());

        let thread_handle = game.main_thread_handle();
        let thread_handle = HANDLE(thread_handle.as_raw_handle());

        let main_thread_id = unsafe { GetThreadId(thread_handle) };

        info!(process_id, main_thread_id, "attaching to process");

        inject_dll(process_handle, &dll_path)
            .inspect_err(move |_| unsafe {
                let _ = TerminateProcess(process_handle, 1);
            })
            .wrap_err("failed to inject mod host DLL")?;

        info!("Successfully injected mod host DLL");

        Ok(Launched {
            process_id,
            main_thread_id,
        })
    }

    pub fn join(self) -> io::Result<()> {
        if let Some(mut child) = self.child {
            child.wait()?;
        }
        Ok(())
    }
}

fn inject_dll(process_handle: HANDLE, path: &Path) -> eyre::Result<()> {
    let path = path
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect::<Vec<_>>();

    unsafe {
        let kernel32 = GetModuleHandleW(w!("kernel32.dll"))?;
        let load_library = GetProcAddress(kernel32, s!("LoadLibraryW"));

        let path_str = VirtualAllocEx(
            process_handle,
            None,
            path.len() * 2,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_EXECUTE_READWRITE,
        );

        WriteProcessMemory(
            process_handle,
            path_str,
            path.as_ptr() as *const c_void,
            path.len() * 2,
            None,
        )?;

        let thread = CreateRemoteThread(
            process_handle,
            None,
            0,
            Some(mem::transmute(load_library)),
            Some(path_str),
            0,
            None,
        )?;

        if WaitForSingleObject(thread, INFINITE) != WAIT_OBJECT_0 {
            return Err(WinError::from_thread().into());
        }

        CloseHandle(thread)?;
    }

    Ok(())
}
